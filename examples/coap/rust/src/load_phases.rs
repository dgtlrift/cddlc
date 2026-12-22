//! The load test's phases beyond the mix (load.rs): dedup, multicast and
//! oscore, as the Java app's (../java/src/main/java/example/coap/LoadTest.java).
//!
//! dedup and multicast build their datagrams with coap-lite and send them
//! from a plain socket: coap-rs's client gives each message a fresh Message
//! ID and sends one copy.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coap_lite::{CoapOption, MessageClass, MessageType, Packet, RequestType, ResponseType};
use tokio::net::UdpSocket;
use tokio::time::Instant;

use crate::client::Client;
use crate::load::{open, Bodies, Load, Outcome, MIX};
use crate::model;
use crate::server::{uint, CBOR, SENML_CBOR};

fn quote(s: &str) -> String {
    s.replace('"', "'")
}

fn failed(label: &str, why: impl std::fmt::Display) -> Outcome {
    Outcome {
        line: format!("LOAD {label} first_error=\"{}\"", quote(&why.to_string())),
        pass: false,
    }
}

fn random<const N: usize>() -> [u8; N] {
    // Not for keys: tokens and a starting Message ID only.
    let mut b = [0u8; N];
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut x = seed as u64 ^ (std::process::id() as u64) << 32;
    for v in b.iter_mut() {
        // xorshift
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *v = x as u8;
    }
    b
}

fn request(ty: MessageType, mid: u16, token: Vec<u8>, method: RequestType, path: &str) -> Packet {
    let mut p = Packet::new();
    p.header.set_type(ty);
    p.header.message_id = mid;
    p.header.code = MessageClass::Request(method);
    p.set_token(token);
    for seg in path.trim_matches('/').split('/') {
        p.add_option(CoapOption::UriPath, seg.as_bytes().to_vec());
    }
    p
}

/// The interface's IPv4 address, for IP_MULTICAST_IF.
fn iface_v4(name: &str) -> Option<Ipv4Addr> {
    let mut found = None;
    // SAFETY: getifaddrs fills a list we only read and then free; each
    // ifa_name is a NUL-terminated string, and an AF_INET ifa_addr is a
    // sockaddr_in.
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return None;
        }
        let mut at = list;
        while !at.is_null() {
            let ifa = &*at;
            if !ifa.ifa_addr.is_null()
                && i32::from((*ifa.ifa_addr).sa_family) == libc::AF_INET
                && std::ffi::CStr::from_ptr(ifa.ifa_name).to_str() == Ok(name)
            {
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                found = Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)));
                break;
            }
            at = ifa.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    found
}

/// The dedup phase's socket, on a random port from 20000 to 32767: outside
/// the ephemeral ports (Linux 32768 to 60999, macOS from 49152), so no
/// earlier client of this run can have just used it. A server keeps each
/// exchange by address and Message ID for EXCHANGE_LIFETIME (247 s); a reused
/// port whose Message IDs it has seen gets the old answers, and the POSTs
/// aren't processed.
async fn dedup_socket() -> std::io::Result<UdpSocket> {
    let mut last = None;
    for _ in 0..50 {
        let port = 20000 + u16::from_be_bytes(random::<2>()) % 12768;
        match UdpSocket::bind(("0.0.0.0", port)).await {
            Ok(s) => return Ok(s),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free port")))
}

impl Load {
    /// /stats's count of POSTs processed.
    async fn posts(&self) -> Result<u64, String> {
        let c = Client::open(&self.uri, self.pki.as_ref(), self.timeout).await?;
        let r = c.get("/stats", Some(CBOR)).await;
        if r.code != "2.05" {
            return Err(format!("GET /stats: {}", r.code));
        }
        Ok(model::decode::<model::DeviceStats>(&r.payload)?.posts)
    }

    /// Confirmable POSTs, each datagram sent twice, as a network that
    /// duplicates would. The server must process each once (RFC 7252 §4.5)
    /// and answer both copies (or the first).
    pub(crate) async fn dedup(&self, label: &str, bodies: &Bodies) -> Outcome {
        let pairs = (self.seconds * 20.0).clamp(20.0, 500.0) as u64;
        let authority = self
            .uri
            .split("://")
            .nth(1)
            .unwrap_or("")
            .trim_end_matches('/');
        let before = match self.posts().await {
            Ok(n) => n,
            Err(e) => return failed(label, e),
        };
        let sock = match dedup_socket().await {
            Ok(s) => s,
            Err(e) => return failed(label, e),
        };
        if let Err(e) = sock.connect(authority).await {
            return failed(label, e);
        }
        let wait = self.timeout.min(Duration::from_secs(2));
        let (mut answered, mut both, mut identical) = (0u64, 0u64, 0u64);
        let mut first_error: Option<String> = None;
        let mut mid = u16::from_be_bytes(random::<2>());
        let t0 = Instant::now();
        let mut buf = [0u8; 2048];
        for _ in 0..pairs {
            mid = mid.wrapping_add(1);
            let mut p = request(
                MessageType::Confirmable,
                mid,
                random::<4>().to_vec(),
                RequestType::Post,
                "/3303/0",
            );
            p.add_option(CoapOption::ContentFormat, uint(SENML_CBOR));
            p.payload = bodies.readings.clone();
            let dgram = p.to_bytes().expect("a request that encodes");
            let _ = sock.send(&dgram).await;
            let _ = sock.send(&dgram).await;
            let mut got: Vec<Vec<u8>> = vec![];
            let mut deadline = Instant::now() + wait;
            while got.len() < 2 {
                let Ok(Ok(n)) = tokio::time::timeout_at(deadline, sock.recv(&mut buf)).await else {
                    break;
                };
                // A server may answer the copy too (with the same ACK) or
                // not, if it came while the first was being processed:
                // either is right (RFC 7252 §4.5), so don't wait long.
                deadline = Instant::now() + Duration::from_millis(100);
                let Ok(r) = Packet::from_bytes(&buf[..n]) else {
                    continue;
                };
                if r.header.message_id != mid {
                    continue;
                }
                if r.header.code != MessageClass::Response(ResponseType::Changed) {
                    first_error.get_or_insert(format!("expected 2.04, got {}", r.header.code));
                    continue;
                }
                got.push(buf[..n].to_vec());
            }
            answered += u64::from(!got.is_empty());
            if got.len() == 2 {
                both += 1;
                identical += u64::from(got[0] == got[1]);
            }
        }
        let elapsed = t0.elapsed().as_secs_f64();
        let processed = match self.posts().await {
            Ok(n) => n.saturating_sub(before),
            Err(e) => return failed(label, e),
        };
        let errors = processed.abs_diff(pairs) + (pairs - answered);
        if processed != pairs && first_error.is_none() {
            first_error = Some(format!(
                "the server processed {processed} POSTs for {pairs} (each sent twice)"
            ));
        }
        let mut line = format!(
            "LOAD {label} duplicates={pairs} processed={processed} answered={answered} \
             answered_twice={both} identical={identical} errors={errors} seconds={elapsed:.1}"
        );
        if let Some(e) = first_error {
            line += &format!(" first_error=\"{}\"", quote(&e));
        }
        Outcome {
            line,
            pass: errors == 0,
        }
    }

    /// Non-confirmable GET /config to the group, 50 a second (a modest pace,
    /// whatever --rate says: multicast reaches every host on the link), then
    /// the servers' leisure. Each must be answered by a response that decodes.
    pub(crate) async fn multicast(&self, label: &str, group: &str) -> Outcome {
        use socket2::{Domain, Protocol, Socket, Type};
        const PACE: f64 = 50.0;
        let to: SocketAddr = match group.parse() {
            Ok(a) => a,
            Err(e) => return failed(label, format!("--mcast {group}: {e}")),
        };
        let sock = match (|| -> std::io::Result<UdpSocket> {
            let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
            s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)).into())?;
            if let Some(name) = &self.mcast_if {
                let addr = iface_v4(name)
                    .ok_or_else(|| std::io::Error::other(format!("no IPv4 address on {name}")))?;
                s.set_multicast_if_v4(&addr)?;
            }
            s.set_multicast_ttl_v4(1)?;
            s.set_nonblocking(true)?;
            UdpSocket::from_std(s.into())
        })() {
            Ok(s) => Arc::new(s),
            Err(e) => return failed(label, e),
        };
        // token -> responses so far
        let answers: Arc<Mutex<HashMap<Vec<u8>, u64>>> = Arc::default();
        let tally: Arc<Mutex<(u64, u64, Option<String>)>> = Arc::default(); // responses, errors, first
        let rx = {
            let (sock, answers, tally) = (sock.clone(), answers.clone(), tally.clone());
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                while let Ok(n) = sock.recv(&mut buf).await {
                    let Ok(r) = Packet::from_bytes(&buf[..n]) else {
                        continue;
                    };
                    let mut a = answers.lock().unwrap();
                    let Some(count) = a.get_mut(r.get_token()) else {
                        continue;
                    };
                    if !matches!(r.header.code, MessageClass::Response(_)) {
                        continue;
                    }
                    *count += 1;
                    let mut t = tally.lock().unwrap();
                    t.0 += 1;
                    let why = if r.header.code != MessageClass::Response(ResponseType::Content) {
                        Some(format!("expected 2.05, got {}", r.header.code))
                    } else {
                        model::decode::<model::DeviceConfig>(&r.payload).err()
                    };
                    if let Some(w) = why {
                        t.1 += 1;
                        t.2.get_or_insert(w);
                    }
                }
            })
        };
        let mut mid = u16::from_be_bytes(random::<2>());
        let mut requests = 0u64;
        let end = Instant::now() + Duration::from_secs_f64(self.seconds);
        let mut next = Instant::now();
        let mut seed = random::<8>();
        while Instant::now() < end {
            mid = mid.wrapping_add(1);
            // A token per request: the seed's bytes, the count in the last two.
            seed[6..8].copy_from_slice(&(requests as u16).to_be_bytes());
            let token = seed[2..8].to_vec();
            let mut p = request(
                MessageType::NonConfirmable,
                mid,
                token.clone(),
                RequestType::Get,
                "/config",
            );
            p.add_option(CoapOption::Accept, uint(CBOR));
            answers.lock().unwrap().insert(token, 0);
            if let Err(e) = sock.send_to(&p.to_bytes().expect("encodes"), to).await {
                rx.abort();
                return failed(label, e);
            }
            requests += 1;
            next += Duration::from_secs_f64(1.0 / PACE);
            tokio::time::sleep_until(next).await;
        }
        // A server waits a random leisure, up to 5 s by default, before it
        // answers a multicast request (RFC 7252 §8.2).
        tokio::time::sleep(Duration::from_millis(5500)).await;
        rx.abort();
        let answered = answers.lock().unwrap().values().filter(|n| **n > 0).count() as u64;
        let (responses, errors, first_error) = tally.lock().unwrap().clone();
        let missing = if requests > 0 {
            1.0 - answered as f64 / requests as f64
        } else {
            1.0
        };
        let mut line = format!(
            "LOAD {label} group={group} requests={requests} answered={answered} responses={responses} \
             errors={errors} timeouts={} rps={PACE:.1} seconds={:.1}",
            requests - answered,
            self.seconds
        );
        if let Some(e) = first_error {
            line += &format!(" first_error=\"{}\"", quote(&e));
        }
        Outcome {
            line,
            pass: requests > 0 && errors == 0 && missing <= self.max_errors,
        }
    }

    /// First, a client whose key is wrong must be refused: a 4.xx, or no
    /// answer (RFC 8613 §8.2: a server that can't decrypt a request "MUST
    /// stop processing" it and only "MAY" answer). Then the mix, every
    /// request and response protected, client i with Sender ID i+1.
    pub(crate) async fn oscore_phase(self: Arc<Self>, label: &str, bodies: Arc<Bodies>) -> Outcome {
        let conf = self.osc.as_ref().expect("oscore.conf").clone();
        // A Sender ID of its own: a mix client's context, made in the same
        // second, would start at the same sequence number, and the server
        // could take it for a replay.
        let bad_id = if usize::from(conf.clients) > self.clients {
            self.clients as u8 + 1
        } else {
            self.clients as u8
        };
        let mut refused = None;
        let mut bad = Load {
            timeout: Duration::from_secs(3),
            ..self.shallow()
        };
        bad.osc = None;
        if let Ok(mut c) = open(&bad).await {
            c.set_oscore(conf.client(bad_id, true));
            let r = c.get("/config", Some(CBOR)).await;
            if !(r.code.starts_with("4.") || r.code == "timeout") {
                refused = Some(format!(
                    "a request with a wrong OSCORE key got {}, not 4.xx or no answer",
                    r.code
                ));
            }
        }
        let o = self.mix(label, MIX, false, false, true, bodies).await;
        match refused {
            None => o,
            Some(why) => Outcome {
                line: format!("{} oscore_error=\"{}\"", o.line, quote(&why)),
                pass: false,
            },
        }
    }

    /// The settings without the feature lists, for a one-off client.
    fn shallow(&self) -> Load {
        Load {
            uri: self.uri.clone(),
            pki: self.pki.clone(),
            timeout: self.timeout,
            clients: self.clients,
            seconds: self.seconds,
            rate: self.rate,
            max_errors: self.max_errors,
            features: vec![],
            mcast: None,
            mcast_if: None,
            osc: None,
        }
    }
}
