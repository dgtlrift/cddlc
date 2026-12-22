//! The contract's load test (../README.md, "Load test"), in phases. Each phase
//! prints one LOAD <transport>/<phase> line, or a SKIP line when it doesn't
//! apply:
//!
//! - <t>: the request mix, confirmable;
//! - non: the mix, non-confirmable;
//! - observe: the mix, with every client also observing /3303/0, the mix's
//!   POSTs making the notifications;
//! - block: a ~4 KB pack up (Block1) and down (Block2).
//!
//! - dedup, multicast, oscore: in load_phases.rs.
//!
//! A phase runs when its feature is asked for (--features): run.sh asks for
//! those both this client and the server under test have. coap-rs has UDP and
//! DTLS only, so TCP and TLS are a SKIP.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Barrier;
use tokio::time::Instant;

use crate::client::{Client, Reply};
use crate::model;
use crate::server::{CBOR, SENML_CBOR};
use crate::transports::{Pki, Transport};

/// The features a phase can be asked for, in order.
pub const FEATURES: &[&str] = &[
    "con",
    "non",
    "observe",
    "dedup",
    "block",
    "multicast",
    "oscore",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    GetConfig,
    PutConfig,
    PostReadings,
    GetReadings,
    PostLarge,
    GetLarge,
}

pub(crate) const MIX: &[Op] = &[
    Op::GetConfig,
    Op::PutConfig,
    Op::PostReadings,
    Op::GetReadings,
];
const BLOCK: &[Op] = &[Op::PostLarge, Op::GetLarge];

/// What one client saw.
#[derive(Default)]
struct Tally {
    requests: u64,
    ok: u64,
    errors: u64,
    timeouts: u64,
    notified: u64,
    latencies: Vec<Duration>,
    first_error: Option<String>,
}

impl Tally {
    fn error(&mut self, why: String) {
        self.errors += 1;
        self.first_error.get_or_insert(why);
    }
}

/// The load command's settings.
pub struct Load {
    pub uri: String,
    pub pki: Option<Pki>,
    pub timeout: Duration,
    pub clients: usize,
    pub seconds: f64,
    pub rate: f64,
    /// The highest error rate a phase passes with, a fraction.
    pub max_errors: f64,
    pub features: Vec<String>,
    /// multicast: GROUP:PORT and the interface (--mcast, --mcast-if).
    pub mcast: Option<String>,
    pub mcast_if: Option<String>,
    /// oscore: DIR/oscore.conf.
    pub osc: Option<crate::oscore::Conf>,
}

/// The fixtures the phases send, and what GET_LARGE expects back.
pub(crate) struct Bodies {
    pub(crate) config: Vec<u8>,
    pub(crate) readings: Vec<u8>,
    pub(crate) large: Vec<u8>,
}

/// A phase's LOAD or SKIP line, and whether it passes.
pub(crate) struct Outcome {
    pub(crate) line: String,
    pub(crate) pass: bool,
}

pub(crate) fn skip(label: &str, why: &str) -> Outcome {
    Outcome {
        line: format!("SKIP {label}: {why}"),
        pass: true,
    }
}

impl Load {
    fn has(&self, f: &str) -> bool {
        self.features.iter().any(|x| x == f)
    }

    /// Every phase asked for against the server at the URI, over `t`; prints
    /// a line each. True when every phase passes.
    pub async fn run(self, t: &Transport) -> bool {
        let me = Arc::new(self);
        let bodies = Arc::new(Bodies {
            config: model::fixture("config-update"),
            readings: model::fixture("readings"),
            large: model::fixture("readings-large"),
        });
        let mut phases: Vec<(String, &[Op], bool, bool)> = vec![(t.id.into(), MIX, false, false)];
        if me.has("non") {
            phases.push((format!("{}/non", t.id), MIX, true, false));
        }
        if me.has("observe") {
            phases.push((format!("{}/observe", t.id), MIX, false, true));
        }
        if me.has("block") {
            phases.push((format!("{}/block", t.id), BLOCK, false, false));
        }
        let mut ok = true;
        for (label, ops, non, observe) in phases {
            if ops == BLOCK {
                // The large pack first, so a GET before any client's POST
                // gets it.
                if let Ok(c) = Client::open(&me.uri, me.pki.as_ref(), me.timeout).await {
                    c.post("/3303/0", bodies.large.clone(), SENML_CBOR).await;
                }
            }
            let o = me
                .clone()
                .mix(&label, ops, non, observe, false, bodies.clone())
                .await;
            ok &= o.pass;
            print_outcome(&o);
        }
        let udp = t.id == "udp";
        if me.has("dedup") {
            let o = if udp {
                me.dedup(&format!("{}/dedup", t.id), &bodies).await
            } else {
                skip(
                    &format!("{}/dedup", t.id),
                    "the load test sends duplicates over UDP only",
                )
            };
            ok &= o.pass;
            print_outcome(&o);
        }
        if me.has("multicast") {
            let label = format!("{}/multicast", t.id);
            let o = match &me.mcast {
                _ if !udp => skip(&label, "multicast is UDP only"),
                None => skip(
                    &label,
                    "no multicast group (--mcast GROUP:PORT --mcast-if IFACE)",
                ),
                Some(group) => me.multicast(&label, group).await,
            };
            ok &= o.pass;
            print_outcome(&o);
        }
        if me.has("oscore") {
            let label = format!("{}/oscore", t.id);
            let o = match &me.osc {
                _ if !udp => skip(&label, "the load test uses OSCORE over UDP only"),
                None => skip(
                    &label,
                    "no oscore.conf in --pki DIR (pki/make-pki.sh DIR oscore)",
                ),
                Some(c) if me.clients > usize::from(c.clients) => skip(
                    &label,
                    &format!("more clients than oscore.conf's {}", c.clients),
                ),
                Some(_) => me.clone().oscore_phase(&label, bodies.clone()).await,
            };
            ok &= o.pass;
            print_outcome(&o);
        }
        ok
    }

    /// The clients, each sending `ops` in turn: closed loop, or at --rate.
    pub(crate) async fn mix(
        self: Arc<Self>,
        label: &str,
        ops: &'static [Op],
        non: bool,
        observe: bool,
        oscore: bool,
        bodies: Arc<Bodies>,
    ) -> Outcome {
        let n = self.clients.max(1);
        // Everyone set up, then the clock starts: the main task waits too.
        let ready = Arc::new(Barrier::new(n + 1));
        let (start_tx, start_rx) = tokio::sync::watch::channel(None::<(Instant, Instant)>);
        let setup_error: Arc<Mutex<Option<String>>> = Arc::default();
        let mut tasks = Vec::with_capacity(n);
        for i in 0..n {
            let (me, bodies, ready, setup_error) = (
                self.clone(),
                bodies.clone(),
                ready.clone(),
                setup_error.clone(),
            );
            let mut start = start_rx.clone();
            tasks.push(tokio::spawn(async move {
                let tally = Arc::new(Mutex::new(Tally::default()));
                let fail = |why: String| {
                    setup_error.lock().unwrap().get_or_insert(why);
                };
                let client = match open(&me).await {
                    Ok(mut c) => {
                        if let (true, Some(conf)) = (oscore, &me.osc) {
                            c.set_oscore(conf.client(i as u8 + 1, false));
                        }
                        // Connect (and handshake) before the clock starts: a
                        // GET, untimed, and confirmable whatever the phase, so
                        // a lost datagram is sent again.
                        let r = c.get("/config", Some(CBOR)).await;
                        c.non = non;
                        if r.code == "2.05" {
                            Some(c)
                        } else {
                            fail(format!("setup GET /config: {}", r.code));
                            None
                        }
                    }
                    Err(e) => {
                        fail(e);
                        None
                    }
                };
                let stop = match (&client, observe) {
                    (Some(c), true) => {
                        let t = tally.clone();
                        match c
                            .observe_start("/3303/0", move |r| notification(&t, r))
                            .await
                        {
                            Ok(s) => Some(s),
                            Err(e) => {
                                fail(e);
                                None
                            }
                        }
                    }
                    _ => None,
                };
                ready.wait().await;
                let Some(c) = client else { return tally };
                if observe && stop.is_none() {
                    return tally;
                }
                let (from, until) = loop {
                    if let Some(w) = *start.borrow_and_update() {
                        break w;
                    }
                    if start.changed().await.is_err() {
                        return tally;
                    }
                };
                me.client_loop(&c, &tally, i, from, until, ops, &bodies)
                    .await;
                if let Some(stop) = stop {
                    // The last POSTs' notifications, then deregister.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    Client::observe_stop(stop).await;
                }
                tally
            }));
        }
        ready.wait().await;
        let from = Instant::now();
        let until = from + Duration::from_secs_f64(self.seconds);
        let _ = start_tx.send(Some((from, until)));
        let mut tallies = Vec::with_capacity(n);
        for t in tasks {
            match t.await {
                Ok(t) => tallies.push(t),
                Err(e) => {
                    setup_error
                        .lock()
                        .unwrap()
                        .get_or_insert(format!("a client panicked: {e}"));
                }
            }
        }
        let elapsed = (until - from).as_secs_f64().max(1e-9);

        let (mut requests, mut ok, mut errors, mut timeouts, mut notes) = (0, 0, 0, 0, 0);
        let mut every_observer_notified = true;
        let mut all = vec![];
        let mut first_error = setup_error.lock().unwrap().clone();
        let setup_failed = first_error.is_some();
        for t in &tallies {
            let t = t.lock().unwrap();
            requests += t.requests;
            ok += t.ok;
            errors += t.errors;
            timeouts += t.timeouts;
            notes += t.notified;
            // The registration's response, and at least one change.
            every_observer_notified &= !observe || t.notified >= 2;
            all.extend_from_slice(&t.latencies);
            if first_error.is_none() {
                first_error = t.first_error.clone();
            }
        }
        all.sort();
        let error_rate = if requests > 0 {
            (errors + timeouts) as f64 / requests as f64
        } else {
            1.0
        };
        let pass = requests > 0
            && !setup_failed
            && error_rate <= self.max_errors
            && every_observer_notified;
        if observe && !every_observer_notified && first_error.is_none() {
            first_error = Some("an observer got no notification".into());
        }
        let max = all.last().copied().unwrap_or_default();
        let mut line = format!(
            "LOAD {label} clients={n} seconds={elapsed:.1} requests={requests} ok={ok} errors={errors} \
             timeouts={timeouts} rps={:.1} p50_ms={:.2} p90_ms={:.2} p99_ms={:.2} max_ms={:.2}",
            requests as f64 / elapsed,
            pct(&all, 0.50),
            pct(&all, 0.90),
            pct(&all, 0.99),
            ms(max)
        );
        if observe {
            line += &format!(" notifications={notes} nps={:.1}", notes as f64 / elapsed);
        }
        if let Some(e) = first_error {
            line += &format!(" first_error=\"{}\"", e.replace('"', "'"));
        }
        Outcome { line, pass }
    }

    #[allow(clippy::too_many_arguments)]
    async fn client_loop(
        &self,
        c: &Client,
        tally: &Mutex<Tally>,
        index: usize,
        from: Instant,
        until: Instant,
        ops: &[Op],
        bodies: &Bodies,
    ) {
        // With a rate, client i sends at start + (i + k * clients) * interval.
        let interval = if self.rate > 0.0 {
            Duration::from_secs_f64(self.clients as f64 / self.rate)
        } else {
            Duration::ZERO
        };
        let mut next = from + interval.mul_f64(index as f64 / self.clients as f64);
        let mut o = index % ops.len();
        loop {
            let now = Instant::now();
            if now >= until {
                return;
            }
            if !interval.is_zero() && now < next {
                tokio::time::sleep_until(next.min(until)).await;
                continue;
            }
            next += interval;
            let which = ops[o];
            o = (o + 1) % ops.len();
            let t0 = Instant::now();
            let r = send(c, which, bodies).await;
            let latency = t0.elapsed();
            let mut t = tally.lock().unwrap();
            t.requests += 1;
            if r.code == "timeout" {
                t.timeouts += 1;
            } else if let Some(why) = check(which, &r, bodies) {
                t.error(format!("{which:?}: {why}"));
            } else {
                t.ok += 1;
                t.latencies.push(latency);
            }
        }
    }
}

/// A client, its DTLS handshake tried up to three times: with eight clients
/// handshaking at once on a loaded machine (CI), webrtc-dtls now and then
/// gives up on one ("Received no response on DTLS handshake"), and a real
/// client would try again.
pub(crate) async fn open(l: &Load) -> Result<Client, String> {
    let mut last = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        match Client::open(&l.uri, l.pki.as_ref(), l.timeout).await {
            Ok(c) => return Ok(c),
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub(crate) fn print_outcome(o: &Outcome) {
    use std::io::Write;
    if o.line.starts_with("LOAD ") {
        let result = if o.pass { "PASS" } else { "FAIL" };
        println!("{} result={result}", o.line);
    } else {
        println!("{}", o.line);
    }
    let _ = std::io::stdout().flush();
}

/// A notification must be a 2.05 with a pack that decodes.
fn notification(t: &Mutex<Tally>, r: Reply) {
    let mut t = t.lock().unwrap();
    t.notified += 1;
    if r.code != "2.05" {
        t.error(format!("notification: expected 2.05, got {}", r.code));
    } else if let Err(e) = model::decode::<model::SenmlPack>(&r.payload) {
        t.error(format!("notification: {e}"));
    }
}

async fn send(c: &Client, o: Op, b: &Bodies) -> Reply {
    match o {
        Op::GetConfig => c.get("/config", Some(CBOR)).await,
        Op::PutConfig => c.put("/config", b.config.clone(), CBOR).await,
        Op::PostReadings => c.post("/3303/0", b.readings.clone(), SENML_CBOR).await,
        Op::PostLarge => c.post("/3303/0", b.large.clone(), SENML_CBOR).await,
        Op::GetReadings | Op::GetLarge => c.get("/3303/0", Some(SENML_CBOR)).await,
    }
}

/// None when the response is what the contract says, or why not.
fn check(o: Op, r: &Reply, b: &Bodies) -> Option<String> {
    let want = match o {
        Op::PutConfig | Op::PostReadings | Op::PostLarge => "2.04",
        _ => "2.05",
    };
    if r.code != want {
        return Some(format!("expected {want}, got {} {}", r.code, r.text()));
    }
    let decoded = match o {
        Op::GetConfig => model::decode::<model::DeviceConfig>(&r.payload).map(|_| ()),
        Op::GetReadings => model::decode::<model::SenmlPack>(&r.payload).map(|_| ()),
        // Every client posts the same large pack, so that's what comes back.
        Op::GetLarge if r.payload != b.large => {
            return Some(format!(
                "expected the large pack ({} bytes), got {} bytes",
                b.large.len(),
                r.payload.len()
            ))
        }
        _ => Ok(()),
    };
    decoded.err()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn pct(sorted: &[Duration], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((p * sorted.len() as f64).ceil() as usize).saturating_sub(1);
    ms(sorted[i.min(sorted.len() - 1)])
}
