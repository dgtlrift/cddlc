//! The contract's client requests against one server URI, on coap-rs.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use coap::client::{CoAPClient, ObserveMessage, UdpCoAPClient};
use coap::dtls::{DtlsConnection, UdpDtlsConfig};
use coap::request::RequestBuilder;
use coap_lite::{CoapOption, CoapRequest, MessageClass, Packet, RequestType};
use tokio::net::lookup_host;
use tokio::sync::Notify;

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

/// coap-rs has a client type per transport.
enum Inner {
    Udp(UdpCoAPClient),
    Dtls(CoAPClient<DtlsConnection>),
}

pub struct Client {
    inner: Inner,
    domain: String,
}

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
                Inner::Dtls(c)
            }
            Kind::None => return Err(t.unsupported.unwrap_or("unsupported").into()),
        };
        Ok(Client {
            inner,
            domain: authority.to_string(),
        })
    }

    fn request(
        &self,
        method: RequestType,
        path: &str,
        opts: Vec<(CoapOption, Vec<u8>)>,
        body: Option<Vec<u8>>,
    ) -> CoapRequest<std::net::SocketAddr> {
        RequestBuilder::new(path, method)
            .domain(self.domain.clone())
            .options(opts)
            .data(body)
            .build()
    }

    async fn send(&self, req: CoapRequest<std::net::SocketAddr>) -> Reply {
        let r = match &self.inner {
            Inner::Udp(c) => c.send(req).await,
            Inner::Dtls(c) => c.send(req).await,
        };
        match r {
            Ok(resp) => Reply::of(&resp.message),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Reply {
                code: "timeout".into(),
                format: None,
                payload: vec![],
            },
            Err(e) => Reply::failed(e),
        }
    }

    pub async fn get(&self, path: &str, accept: Option<u32>) -> Reply {
        let opts = accept
            .map(|a| vec![(CoapOption::Accept, uint(a))])
            .unwrap_or_default();
        self.send(self.request(RequestType::Get, path, opts, None))
            .await
    }

    pub async fn put(&self, path: &str, body: Vec<u8>, format: u32) -> Reply {
        self.send(self.request(
            RequestType::Put,
            path,
            vec![(CoapOption::ContentFormat, uint(format))],
            Some(body),
        ))
        .await
    }

    pub async fn post(&self, path: &str, body: Vec<u8>, format: u32) -> Reply {
        self.send(self.request(
            RequestType::Post,
            path,
            vec![(CoapOption::ContentFormat, uint(format))],
            Some(body),
        ))
        .await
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
            move |m: std::io::Result<Packet>| {
                if let Ok(p) = m {
                    if matches!(p.header.code, MessageClass::Response(_)) {
                        got.lock().unwrap().push(Reply::of(&p));
                        arrived.notify_one();
                    }
                }
            }
        };
        let req = self.request(RequestType::Get, path, vec![], None);
        let stop = match &self.inner {
            Inner::Udp(c) => c.observe_with(req, handler).await,
            Inner::Dtls(c) => c.observe_with(req, handler).await,
        };
        let Ok(stop) = stop else { return vec![] };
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
        // Deregisters (a GET with Observe 1).
        let _ = stop.send(ObserveMessage::Terminate);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut v = got.lock().unwrap().clone();
        v.truncate(count);
        v
    }
}
