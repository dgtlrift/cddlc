//! The contract's scenario (examples/coap/README.md), against one server. Each
//! step prints one line: PASS <transport> <step>, or FAIL with why.

use std::time::Duration;

use crate::client::{Client, Reply};
use crate::model::{self, DeviceConfig, SenmlPack};
use crate::server::{CBOR, SENML_CBOR};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn expect(what: &str, r: &Reply) -> Result<(), String> {
    if r.code == what {
        return Ok(());
    }
    if r.code.starts_with("4.") && !r.payload.is_empty() {
        Err(format!("expected {what}, got {} ({})", r.code, r.text()))
    } else {
        Err(format!("expected {what}, got {}", r.code))
    }
}

pub struct Scenario<'a> {
    c: &'a Client,
    label: &'a str,
    failed: usize,
}

impl<'a> Scenario<'a> {
    pub fn new(c: &'a Client, label: &'a str) -> Self {
        Scenario {
            c,
            label,
            failed: 0,
        }
    }

    fn report(&mut self, name: &str, r: Result<(), String>) {
        match r {
            Ok(()) => println!("PASS {} {name}", self.label),
            Err(why) => {
                self.failed += 1;
                println!("FAIL {} {name}: {why}", self.label);
            }
        }
    }

    pub async fn run(mut self) -> bool {
        let r = self.discover().await;
        self.report("discover", r);
        let r = self.put_config("config-default").await;
        self.report("put-config default", r);
        let r = self.put_config("config-update").await;
        self.report("put-config update", r);
        let r = self.put_invalid().await;
        self.report("put-config constraint", r);
        let r = self.put_wrong_format().await;
        self.report("put-config content-format", r);
        let r = self.post_readings().await;
        self.report("post-readings", r);
        let r = self.observe().await;
        self.report("observe", r);
        self.failed == 0
    }

    async fn discover(&self) -> Result<(), String> {
        let links = self.c.discover().await;
        for want in ["/3303/0", "/config"] {
            if !links.iter().any(|l| l == want) {
                return Err(format!(
                    "expected {want} in /.well-known/core, got {links:?}"
                ));
            }
        }
        Ok(())
    }

    async fn config_is(&self, want: &[u8]) -> Result<(), String> {
        let get = self.c.get("/config", Some(CBOR)).await;
        expect("2.05", &get)?;
        if get.format != Some(CBOR) {
            return Err(format!("expected Content-Format 60, got {:?}", get.format));
        }
        if get.payload != want {
            return Err(format!("expected {}, got {}", hex(want), hex(&get.payload)));
        }
        model::decode::<DeviceConfig>(&get.payload).map(|_| ())
    }

    /// PUT a fixture, then GET: the same bytes.
    async fn put_config(&self, name: &str) -> Result<(), String> {
        let want = model::fixture(name);
        expect("2.04", &self.c.put("/config", want.clone(), CBOR).await)?;
        self.config_is(&want).await
    }

    /// interval 7200 breaks `.le 3600`: 4.00, and the configuration stays as it was.
    async fn put_invalid(&self) -> Result<(), String> {
        expect(
            "4.00",
            &self
                .c
                .put("/config", model::fixture("config-invalid"), CBOR)
                .await,
        )?;
        self.config_is(&model::fixture("config-update")).await
    }

    /// CBOR sent as text/plain: 4.15.
    async fn put_wrong_format(&self) -> Result<(), String> {
        expect(
            "4.15",
            &self
                .c
                .put("/config", model::fixture("config-default"), 0)
                .await,
        )?;
        self.config_is(&model::fixture("config-update")).await
    }

    /// POST the readings fixture, then GET: the same pack, byte for byte.
    async fn post_readings(&self) -> Result<(), String> {
        let want = model::fixture("readings");
        expect(
            "2.04",
            &self.c.post("/3303/0", want.clone(), SENML_CBOR).await,
        )?;
        let get = self.c.get("/3303/0", Some(SENML_CBOR)).await;
        expect("2.05", &get)?;
        if get.format != Some(SENML_CBOR) {
            return Err(format!("expected Content-Format 112, got {:?}", get.format));
        }
        if get.payload != want {
            return Err(format!(
                "expected {}, got {}",
                hex(&want),
                hex(&get.payload)
            ));
        }
        Ok(())
    }

    /// Observe, then POST the readings fixture after each notification but
    /// the last: three notifications, each a pack that decodes, the last the
    /// fixture's bytes.
    async fn observe(&self) -> Result<(), String> {
        let want = model::fixture("readings");
        let got = self
            .c
            .observe("/3303/0", 3, Duration::from_secs(15), || async {
                self.c.post("/3303/0", want.clone(), SENML_CBOR).await;
            })
            .await;
        if got.len() < 3 {
            return Err(format!("expected 3 notifications, got {}", got.len()));
        }
        for r in &got {
            expect("2.05", r)?;
            model::decode::<SenmlPack>(&r.payload)?;
        }
        if got[2].payload != want {
            return Err(format!(
                "expected the last notification {}, got {}",
                hex(&want),
                hex(&got[2].payload)
            ));
        }
        Ok(())
    }
}
