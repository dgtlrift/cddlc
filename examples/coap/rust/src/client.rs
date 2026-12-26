//! The contract's client requests against one server URI, on coap-rs.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coap::client::{CoAPClient, ObserveMessage, UdpCoAPClient};
use coap::dtls::{DtlsConnection, UdpDtlsConfig};
use coap::request::RequestBuilder;
use coap_lite::{CoapOption, CoapRequest, MessageClass, Packet, RequestType};
use tokio::net::lookup_host;
use tokio::sync::Notify;

use crate::oscore::ClientOscore;
use crate::server::{option_uint, uint};
use crate::transports::{self, Kind, Pki};

/// A response: its code (2.05), Content-Format and payload.
#[derive(Debug, Clone)]
pub struct Reply {
    pub code: String,
    pub format: Option<u32>,
    pub payload: Vec<u8>,
}

impl Reply {
    fn of(p: &Packet) -> Reply {
        let c: u8 = p.header.code.into();
        Reply {
            code: format!("{}.{:02}", c >> 5, c & 0x1f),
            format: option_uint(p, CoapOption::ContentFormat),
            payload: p.payload.clone(),
        }
    }

    fn failed(why: impl std::fmt::Display) -> Reply {
        Reply {
            code: format!("error ({why})"),
            format: None,
            payload: vec![],
        }
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.payload).into_owned()
    }
}

/// Block1 is ours, in 512-byte blocks (SZX 5), not coap-rs's: coap-rs fails a
/// transfer whose server asks for smaller blocks ("negotiating block size is
/// currently unsupported"), and Californium and libcoap ask for 512; and it
/// wants Block1 in the final response, which libcoap 4.3.5b leaves out.
const BLOCK1_SIZE: usize = 512;
const BLOCK1_SZX: u32 = 5;

/// coap-rs has a client type per transport.
enum Inner {
    Udp(UdpCoAPClient),
    Dtls(CoAPClient<DtlsConnection>),
}

pub struct Client {
    inner: Inner,
    domain: String,
    /// Requests go non-confirmable (the load test's non phase).
    pub non: bool,
    /// Every request OSCORE-protected (the load test's oscore phase, UDP).
    oscore: Option<Mutex<ClientOscore>>,
    /// Tokens: a random base, and a count of requests.
    token_base: u64,
    tokens: AtomicU64,
    /// How long coap-rs waits for a response.
    timeout: Duration,
}

/// Prints one of the first few diagnostics (to stderr, the load test's log):
/// enough to show what went wrong without a line per request under load.
fn diagnose(what: std::fmt::Arguments) {
    static PRINTED: AtomicUsize = AtomicUsize::new(0);
    if PRINTED.fetch_add(1, Ordering::Relaxed) < 10 {
        eprintln!("{what}");
    }
}

/// Stops an observation that `observe_start` began.
pub type ObserveStop = tokio::sync::oneshot::Sender<ObserveMessage>;

impl Client {
    pub async fn open(uri: &str, pki: Option<&Pki>, timeout: Duration) -> Result<Client, String> {
        let t = transports::by_scheme(uri)?;
        if let Some(why) = t.unsupported {
            return Err(why.into());
        }
        let authority = uri.split("://").nth(1).unwrap_or("").trim_end_matches('/');
        let host = authority
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(authority);
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let addr = lookup_host(authority)
            .await
            .map_err(|e| format!("{authority}: {e}"))?
            .next()
            .ok_or_else(|| format!("{authority}: no address"))?;
        let inner = match t.kind {
            Kind::Udp => {
                let mut c = UdpCoAPClient::new(addr).await.map_err(|e| e.to_string())?;
                c.set_receive_timeout(timeout);
                c.set_block1_size(usize::MAX);
                Inner::Udp(c)
            }
            Kind::Dtls => {
                let pki = pki.ok_or("dtls needs certificates: --pki DIR")?;
                let config = UdpDtlsConfig {
                    config: pki.dtls_client(host)?,
                    dest_addr: addr,
                };
                let mut c = CoAPClient::from_udp_dtls_config(config)
                    .await
                    .map_err(|e| e.to_string())?;
                c.set_receive_timeout(timeout);
                c.set_block1_size(usize::MAX);
                Inner::Dtls(c)
            }
            Kind::None => return Err(t.unsupported.unwrap_or("unsupported").into()),
        };
        Ok(Client {
            inner,
            domain: authority.to_string(),
            non: false,
            oscore: None,
            token_base: {
                use std::hash::{BuildHasher, Hasher};
                // RandomState is seeded randomly per instance.
                std::collections::hash_map::RandomState::new()
                    .build_hasher()
                    .finish()
            },
            tokens: AtomicU64::new(0),
            timeout,
        })
    }

    /// Protects every request with `osc` from now on, and opens each
    /// response with it (RFC 8613).
    pub fn set_oscore(&mut self, osc: ClientOscore) {
        self.oscore = Some(Mutex::new(osc));
    }

    fn request(
        &self,
        method: RequestType,
        path: &str,
        opts: Vec<(CoapOption, Vec<u8>)>,
        body: Option<Vec<u8>>,
    ) -> CoapRequest<std::net::SocketAddr> {
        // A token of its own per request (RFC 7252 §5.3.1): coap-rs leaves it
        // empty unless observing, and a server that finds a response's
        // OSCORE context by token (Californium) mixed up two clients' empty
        // ones. A random prefix per client, then a count.
        let n = self.tokens.fetch_add(1, Ordering::Relaxed);
        let token = (self.token_base ^ n).to_be_bytes().to_vec();
        RequestBuilder::new(path, method)
            .domain(self.domain.clone())
            .token(Some(token))
            .confirmable(!self.non)
            .options(opts)
            .data(body)
            .build()
    }

    /// One exchange (coap-rs follows Block2), as a packet, or the Reply that
    /// says why not.
    async fn exchange(&self, mut req: CoapRequest<std::net::SocketAddr>) -> Result<Packet, Reply> {
        let ex = self.oscore.as_ref().map(|o| {
            let (protected, ex) = o.lock().unwrap().protect(&req.message);
            req.message = protected;
            ex
        });
        let token = req.message.get_token().to_vec();
        let t0 = Instant::now();
        let r = match &self.inner {
            Inner::Udp(c) => c.send(req).await,
            Inner::Dtls(c) => c.send(req).await,
        };
        // coap-rs reports TimedOut also when the exchange's channel closes
        // before any response (its synchronizer dropped the sender): that's
        // no timeout, and it answers at once.
        if let Err(e) = &r {
            let took = t0.elapsed();
            if e.kind() == std::io::ErrorKind::TimedOut && took < self.timeout / 2 {
                let why = format!(
                    "no response after {} ms (token {}): the exchange ended early, not a timeout",
                    took.as_millis(),
                    hex(&token)
                );
                diagnose(format_args!("{why}"));
                return Err(Reply::failed(why));
            }
        }
        match r {
            Ok(resp) => match (&self.oscore, ex) {
                (Some(o), Some(ex)) => o
                    .lock()
                    .unwrap()
                    .unprotect(&resp.message, &ex)
                    .map_err(Reply::failed),
                _ => Ok(resp.message),
            },
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Err(Reply {
                code: "timeout".into(),
                format: None,
                payload: vec![],
            }),
            Err(e) => Err(Reply::failed(e)),
        }
    }

    async fn send(&self, req: CoapRequest<std::net::SocketAddr>) -> Reply {
        match self.exchange(req).await {
            Ok(p) => Reply::of(&p),
            Err(r) => r,
        }
    }

    /// A PUT or POST, its body in Block1 blocks when it doesn't fit in one.
    async fn send_body(
        &self,
        method: RequestType,
        path: &str,
        body: Vec<u8>,
        format: u32,
    ) -> Reply {
        let format = (CoapOption::ContentFormat, uint(format));
        if body.len() <= BLOCK1_SIZE {
            return self
                .send(self.request(method, path, vec![format], Some(body)))
                .await;
        }
        let blocks: Vec<&[u8]> = body.chunks(BLOCK1_SIZE).collect();
        for (num, chunk) in blocks.iter().enumerate() {
            let more = num + 1 < blocks.len();
            let block1 = ((num as u32) << 4) | (u32::from(more) << 3) | BLOCK1_SZX;
            let req = self.request(
                method,
                path,
                vec![format.clone(), (CoapOption::Block1, uint(block1))],
                Some(chunk.to_vec()),
            );
            let p = match self.exchange(req).await {
                Ok(p) => p,
                Err(r) => return r,
            };
            let reply = Reply::of(&p);
            // Every block but the last gets a 2.31 Continue for it.
            if !more {
                return reply;
            }
            if reply.code != "2.31" {
                return reply;
            }
            match option_uint(&p, CoapOption::Block1) {
                Some(b) if b >> 4 == num as u32 && b & 7 == BLOCK1_SZX => {}
                b => {
                    return Reply::failed(format!(
                        "block {num}: the 2.31's Block1 is {b:?}, not block {num} of 512 bytes"
                    ))
                }
            }
        }
        unreachable!("the last block returns")
    }

    pub async fn get(&self, path: &str, accept: Option<u32>) -> Reply {
        let opts = accept
            .map(|a| vec![(CoapOption::Accept, uint(a))])
            .unwrap_or_default();
        self.send(self.request(RequestType::Get, path, opts, None))
            .await
    }

    pub async fn put(&self, path: &str, body: Vec<u8>, format: u32) -> Reply {
        self.send_body(RequestType::Put, path, body, format).await
    }

    pub async fn post(&self, path: &str, body: Vec<u8>, format: u32) -> Reply {
        self.send_body(RequestType::Post, path, body, format).await
    }

    /// The links in /.well-known/core.
    pub async fn discover(&self) -> Vec<String> {
        let r = self.get("/.well-known/core", None).await;
        r.text()
            .split(',')
            .filter_map(|l| Some(l.split_once('<')?.1.split_once('>')?.0.to_string()))
            .collect()
    }

    /// The first `count` notifications of `path`'s observation, then cancels
    /// it. After each notification but the last, `between` runs (the scenario
    /// POSTs there, so the next notification comes).
    pub async fn observe<F, Fut>(
        &self,
        path: &str,
        count: usize,
        wait: Duration,
        mut between: F,
    ) -> Vec<Reply>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let got: Arc<Mutex<Vec<Reply>>> = Arc::default();
        let arrived = Arc::new(Notify::new());
        let handler = {
            let (got, arrived) = (got.clone(), arrived.clone());
            move |r: Reply| {
                got.lock().unwrap().push(r);
                arrived.notify_one();
            }
        };
        let Ok(stop) = self.observe_start(path, handler).await else {
            return vec![];
        };
        let deadline = tokio::time::Instant::now() + wait;
        let mut seen = 0;
        loop {
            let n = got.lock().unwrap().len();
            if n >= count {
                break;
            }
            if n > seen {
                seen = n;
                between().await;
                continue;
            }
            if tokio::time::timeout_at(deadline, arrived.notified())
                .await
                .is_err()
            {
                break;
            }
        }
        Client::observe_stop(stop).await;
        let mut v = got.lock().unwrap().clone();
        v.truncate(count);
        v
    }

    /// Observes `path` until the returned sender stops it: `on` gets the
    /// registration's response and each notification.
    pub async fn observe_start(
        &self,
        path: &str,
        on: impl FnMut(Reply) + Send + 'static,
    ) -> Result<ObserveStop, String> {
        let req = self.request(RequestType::Get, path, vec![], None);
        let handler = handler_of(on);
        match &self.inner {
            Inner::Udp(c) => c.observe_with(req, handler).await,
            Inner::Dtls(c) => c.observe_with(req, handler).await,
        }
        .map_err(|e| format!("observe {path}: {e}"))
    }

    /// Deregisters (a GET with Observe 1), and gives it a moment to go.
    pub async fn observe_stop(stop: ObserveStop) {
        let _ = stop.send(ObserveMessage::Terminate);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// coap-rs hands an observation's handler every packet; ours gets responses.
fn handler_of(
    mut on: impl FnMut(Reply) + Send + 'static,
) -> impl FnMut(std::io::Result<Packet>) + Send + 'static {
    move |m| match m {
        Ok(p) => {
            if matches!(p.header.code, MessageClass::Response(_)) {
                on(Reply::of(&p));
            }
        }
        // The observation's channel failed: coap-rs's receive loop ended,
        // or a notification's Block2 transfer did.
        Err(e) => diagnose(format_args!("observe: {e}")),
    }
}

/// Bytes as lower-case hex.
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
