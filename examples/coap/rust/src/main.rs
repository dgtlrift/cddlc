//! The Rust CoAP reference application. See README.md, and the contract in
//! ../README.md.

mod client;
mod load;
mod load_phases;
mod model;
mod oscore;
mod scenario;
mod server;
mod transports;

use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncReadExt;

use client::{Client, Reply};
use scenario::Scenario;
use transports::{Pki, Transport, TRANSPORTS};

const USAGE: &str = "usage:
  coap-device server     [--host H] [--port P] [--transports LIST] [--pki DIR] [--node NAME] [--tick-ms N] [--detach]
                         [--mcast GROUP:PORT --mcast-if IFACE]
  coap-device client     --uri URI [--pki DIR] [--node NAME] COMMAND
      get-readings | post-readings | get-config | put-config [FIXTURE] | observe [--count N] | discover
  coap-device scenario   --uri URI [--pki DIR] [--node NAME]
  coap-device loopback   [--transports LIST] [--pki DIR] [--node NAME]
  coap-device load       --uri URI [--pki DIR] [--node NAME] [--clients N] [--seconds S] [--rate R]
                         [--max-errors PCT] [--features LIST]
  coap-device transports
  coap-device capabilities

LIST is a comma-separated list of udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp
(default: all). URI schemes: coap (UDP), coap+tcp, coap+sctp, coaps (DTLS),
coaps+tcp (TLS), coaps+sctp, coaps+sctp-group.
--pki DIR holds DIR/NAME.key, DIR/NAME.crt and DIR/ca.crt (pki/make-pki.sh);
NAME defaults to localhost. --port P: coap on P, coaps on P+1 (default 5683;
0 picks free ports).
";

const CAPABILITIES: &str = "server con yes
server non yes
server observe yes
server dedup yes
server block yes
server multicast yes
server oscore yes
client con yes
client non yes
client observe yes
client dedup yes
client block yes
client multicast yes
client oscore yes
";

/// The options every command takes, before or after the command.
struct Args {
    command: Option<String>,
    host: String,
    port: u16,
    transports: String,
    pki: Option<Pki>,
    uri: Option<String>,
    count: usize,
    tick_ms: u64,
    timeout: Duration,
    detach: bool,
    mcast: Option<String>,
    mcast_if: Option<String>,
    pki_dir: Option<String>,
    rest: Vec<String>,
    clients: usize,
    seconds: f64,
    rate: f64,
    max_errors: f64,
    features: String,
}

fn parse(argv: Vec<String>) -> Result<Args, String> {
    let mut a = Args {
        command: None,
        host: "127.0.0.1".into(),
        port: 5683,
        transports: TRANSPORTS
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>()
            .join(","),
        pki: None,
        uri: None,
        count: 3,
        tick_ms: 0,
        timeout: Duration::from_secs(10),
        detach: false,
        mcast: None,
        mcast_if: None,
        pki_dir: None,
        rest: vec![],
        clients: 8,
        seconds: 10.0,
        rate: 0.0,
        max_errors: 1.0,
        features: "con".into(),
    };
    let (mut pki_dir, mut node) = (None, "localhost".to_string());
    let mut it = argv.into_iter();
    while let Some(s) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{s} needs a value"));
        let num = |v: String| v.parse::<u64>().map_err(|e| format!("{v}: {e}"));
        let fnum = |v: String| match v.parse::<f64>() {
            Ok(f) if f.is_finite() && f >= 0.0 => Ok(f),
            _ => Err(format!("{s}: '{v}' isn't a number")),
        };
        match s.as_str() {
            "--host" => a.host = val()?,
            "--port" => a.port = num(val()?)? as u16,
            "--transports" => a.transports = val()?,
            "--pki" => pki_dir = Some(val()?),
            "--node" => node = val()?,
            "--uri" => a.uri = Some(val()?),
            "--count" => a.count = num(val()?)? as usize,
            "--tick-ms" => a.tick_ms = num(val()?)?,
            "--timeout-ms" => a.timeout = Duration::from_millis(num(val()?)?),
            "--detach" => a.detach = true,
            "--mcast" => a.mcast = Some(val()?),
            "--mcast-if" => a.mcast_if = Some(val()?),
            "--clients" => a.clients = num(val()?)?.max(1) as usize,
            "--seconds" => a.seconds = fnum(val()?)?,
            "--rate" => a.rate = fnum(val()?)?,
            "--max-errors" => a.max_errors = fnum(val()?)?,
            "--features" => a.features = val()?,
            _ if a.command.is_none() => a.command = Some(s),
            _ => a.rest.push(s),
        }
    }
    a.pki = Pki::load(pki_dir.as_deref(), &node)?;
    a.pki_dir = pki_dir;
    Ok(a)
}

fn usage(why: &str) -> ExitCode {
    if !why.is_empty() {
        eprintln!("coap-device: {why}");
    }
    eprint!("{USAGE}");
    ExitCode::from(2)
}

fn skip_reason(t: &Transport, pki: Option<&Pki>) -> Option<&'static str> {
    t.unsupported.or(if t.secure && pki.is_none() {
        Some("no certificates (--pki DIR)")
    } else {
        None
    })
}

fn transport_list(a: &Args) -> Result<Vec<Transport>, String> {
    a.transports
        .split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| transports::by_id(s.trim()))
        .collect()
}

/// Prints LISTEN <uri> for each transport, then READY, and serves until stdin
/// closes or the process is stopped.
async fn server(a: &Args) -> Result<ExitCode, String> {
    let mut serve = vec![];
    for t in transport_list(a)? {
        match skip_reason(&t, a.pki.as_ref()) {
            Some(why) => println!("SKIP {}: {why}", t.id),
            None => serve.push(t),
        }
    }
    let oscore = oscore::Oscore::load(a.pki_dir.as_deref())?;
    let multicast = match (&a.mcast, &a.mcast_if) {
        (None, _) => None,
        (Some(_), None) => return Ok(usage("--mcast needs --mcast-if IFACE")),
        (Some(spec), Some(iface)) => {
            let (group, port) = spec.rsplit_once(':').ok_or("--mcast GROUP:PORT")?;
            let group: std::net::Ipv4Addr = group.parse().map_err(|e| format!("{group}: {e}"))?;
            Some((
                group,
                port.parse::<u16>().map_err(|e| e.to_string())?,
                iface.as_str(),
            ))
        }
    };
    let device = Arc::new(Mutex::new(server::Device::new().with_oscore(oscore)));
    for u in server::start(
        device,
        &a.host,
        a.port,
        &serve,
        a.pki.as_ref(),
        a.tick_ms,
        multicast,
    )
    .await?
    {
        println!("LISTEN {u}");
    }
    println!("READY");
    let stdin = async {
        let mut sink = vec![0u8; 256];
        let mut input = tokio::io::stdin();
        while matches!(input.read(&mut sink).await, Ok(n) if n > 0) {}
    };
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    if a.detach {
        tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    } else {
        tokio::select! { _ = stdin => {}, _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    }
    // Exit here rather than return: tokio::io::stdin() reads on a blocking
    // thread, and the runtime's shutdown waits for that read, which never
    // ends while stdin stays open. So a server stopped by SIGTERM would hang.
    std::process::exit(0)
}

/// A response's code, then its payload decoded with the generated types.
fn show(r: &Reply) {
    println!("{}", r.code);
    if r.payload.is_empty() {
        return;
    }
    match r.format {
        Some(server::SENML_CBOR) => match model::decode::<model::SenmlPack>(&r.payload) {
            Ok(p) => println!("{p:?}"),
            Err(e) => println!("{e}"),
        },
        Some(server::CBOR) => match model::decode::<model::DeviceConfig>(&r.payload) {
            Ok(c) => println!("{c:?}"),
            Err(e) => println!("{e}"),
        },
        _ => println!("{}", r.text()),
    }
}

async fn client(a: &Args) -> Result<ExitCode, String> {
    let (Some(uri), Some(cmd)) = (&a.uri, a.rest.first()) else {
        return Ok(usage("client needs --uri and a command"));
    };
    let c = Client::open(uri, a.pki.as_ref(), a.timeout).await?;
    let r = match cmd.as_str() {
        "discover" => {
            for l in c.discover().await {
                println!("{l}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        "observe" => {
            for n in c
                .observe("/3303/0", a.count, a.timeout * a.count as u32, || async {})
                .await
            {
                show(&n);
            }
            return Ok(ExitCode::SUCCESS);
        }
        "get-readings" => c.get("/3303/0", Some(server::SENML_CBOR)).await,
        "get-config" => c.get("/config", Some(server::CBOR)).await,
        "post-readings" => {
            c.post("/3303/0", model::fixture("readings"), server::SENML_CBOR)
                .await
        }
        "put-config" => {
            let name = a.rest.get(1).map(String::as_str).unwrap_or("config-update");
            c.put("/config", model::fixture(name), server::CBOR).await
        }
        _ => return Ok(usage(&format!("unknown client command '{cmd}'"))),
    };
    show(&r);
    Ok(if r.code.starts_with("2.") {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

async fn scenario(a: &Args) -> Result<ExitCode, String> {
    let Some(uri) = &a.uri else {
        return Ok(usage("scenario needs --uri"));
    };
    let t = transports::by_scheme(uri)?;
    if let Some(why) = skip_reason(&t, a.pki.as_ref()) {
        println!("SKIP {}: {why}", t.id);
        return Ok(ExitCode::SUCCESS);
    }
    let c = match Client::open(uri, a.pki.as_ref(), a.timeout).await {
        Ok(c) => c,
        Err(why) => {
            println!("FAIL {} discover: {why}", t.id);
            return Ok(ExitCode::FAILURE);
        }
    };
    Ok(if Scenario::new(&c, t.id).run().await {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Its own server, on free ports, and its own client, over each transport.
async fn loopback(a: &Args) -> Result<ExitCode, String> {
    let mut ok = true;
    for t in transport_list(a)? {
        if let Some(why) = skip_reason(&t, a.pki.as_ref()) {
            println!("SKIP {}: {why}", t.id);
            continue;
        }
        let device = Arc::new(Mutex::new(server::Device::new()));
        let uris = server::start(device, "127.0.0.1", 0, &[t], a.pki.as_ref(), 0, None).await?;
        match Client::open(&uris[0], a.pki.as_ref(), a.timeout).await {
            Ok(c) => ok &= Scenario::new(&c, t.id).run().await,
            Err(why) => {
                println!("FAIL {} discover: {why}", t.id);
                ok = false;
            }
        }
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The load test against one server URI: a LOAD or SKIP line per phase; exit
/// 0 when every phase passes.
async fn load(a: Args) -> Result<ExitCode, String> {
    let Some(uri) = a.uri.clone() else {
        return Ok(usage("load needs --uri"));
    };
    let t = transports::by_scheme(&uri)?;
    if let Some(why) = skip_reason(&t, a.pki.as_ref()) {
        println!("SKIP {}: {why}", t.id);
        return Ok(ExitCode::SUCCESS);
    }
    let mut features = vec![];
    for f in a
        .features
        .split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty())
    {
        if !load::FEATURES.contains(&f) {
            return Ok(usage(&format!(
                "unknown feature '{f}' {:?}",
                load::FEATURES
            )));
        }
        features.push(f.to_string());
    }
    let l = load::Load {
        uri,
        pki: a.pki,
        timeout: a.timeout,
        clients: a.clients,
        seconds: a.seconds,
        rate: a.rate,
        max_errors: a.max_errors / 100.0,
        features,
        mcast: a.mcast.clone(),
        mcast_if: a.mcast_if.clone(),
        osc: oscore::Conf::read(a.pki_dir.as_deref())?,
    };
    Ok(if l.run(&t).await {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() {
        return usage("");
    }
    let a = match parse(argv) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    let r = match a.command.as_deref() {
        Some("transports") => {
            for t in TRANSPORTS {
                match t.unsupported {
                    None => println!("{} yes", t.id),
                    Some(why) => println!("{} no {why}", t.id),
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Some("capabilities") => {
            // What this app does beyond the scenario, as a server and as a
            // load-test client: "<role> <feature> yes" or "<role> <feature>
            // no <why>". run.sh runs a load-test phase when both sides have it.
            print!("{CAPABILITIES}");
            Ok(ExitCode::SUCCESS)
        }
        Some("server") => server(&a).await,
        Some("client") => client(&a).await,
        Some("scenario") => scenario(&a).await,
        Some("loopback") => loopback(&a).await,
        Some("load") => load(a).await,
        Some(other) => return usage(&format!("unknown command '{other}'")),
        None => return usage("no command"),
    };
    r.unwrap_or_else(|e| {
        eprintln!("coap-device: {e}");
        ExitCode::FAILURE
    })
}
