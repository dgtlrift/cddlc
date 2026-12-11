package example.coap;

import java.io.PrintStream;
import java.util.Arrays;
import java.util.HexFormat;
import java.util.List;

import example.coap.model.DeviceConfig;
import example.coap.model.SenmlPack;

/**
 * The contract's scenario (examples/coap/README.md), against one server. Each
 * step prints one line, {@code PASS <step>} or {@code FAIL <step>: ...}.
 */
public final class Scenario {
    private final DeviceClient client;
    private final PrintStream out;
    private final String label;
    private int failed;

    public Scenario(DeviceClient client, PrintStream out, String label) {
        this.client = client;
        this.out = out;
        this.label = label.isEmpty() ? "" : label + " ";
    }

    /** Runs every step; true when all pass. */
    public boolean run() {
        step("discover", this::discover);
        step("put-config default", () -> putConfig("config-default"));
        step("put-config update", () -> putConfig("config-update"));
        step("put-config constraint", this::putInvalid);
        step("put-config content-format", this::putWrongFormat);
        step("post-readings", this::postReadings);
        step("observe", this::observe);
        return failed == 0;
    }

    private interface Step {
        String check() throws Exception;
    }

    private void step(String name, Step s) {
        String why;
        try {
            why = s.check();
        } catch (Exception e) {
            why = e.getClass().getSimpleName() + ": " + e.getMessage();
        }
        if (why == null) {
            out.println("PASS " + label + name);
        } else {
            failed++;
            out.println("FAIL " + label + name + ": " + why);
        }
        out.flush();
    }

    private static String hex(byte[] b) {
        return b == null ? "none" : HexFormat.of().formatHex(b);
    }

    private static String expect(String what, DeviceClient.Reply r) {
        String s = "expected " + what + ", got " + r.code();
        return r.code().startsWith("4.") && !r.text().isEmpty() ? s + " (" + r.text() + ")" : s;
    }

    private String discover() throws Exception {
        List<String> links = client.discover();
        for (String want : List.of("/3303/0", "/config")) {
            if (!links.contains(want)) return "expected " + want + " in /.well-known/core, got " + links;
        }
        return null;
    }

    /** PUT a fixture, then GET: the same bytes. */
    private String putConfig(String fixture) throws Exception {
        byte[] want = Senml.fixture(fixture);
        var put = client.put("/config", want, DeviceServer.CBOR);
        if (!put.code().equals("2.04")) return expect("2.04", put);
        return getConfigIs(want);
    }

    private String getConfigIs(byte[] want) throws Exception {
        var get = client.get("/config", DeviceServer.CBOR);
        if (!get.code().equals("2.05")) return expect("2.05", get);
        if (get.format() != DeviceServer.CBOR) return "expected Content-Format 60, got " + get.format();
        if (!Arrays.equals(get.payload(), want)) {
            return "expected " + hex(want) + ", got " + hex(get.payload());
        }
        DeviceConfig.decode(get.payload());
        return null;
    }

    /** interval 7200 breaks `.le 3600`: 4.00, and the configuration stays as it was. */
    private String putInvalid() throws Exception {
        var put = client.put("/config", Senml.fixture("config-invalid"), DeviceServer.CBOR);
        if (!put.code().equals("4.00")) return expect("4.00", put);
        return getConfigIs(Senml.fixture("config-update"));
    }

    /** CBOR sent as text/plain: 4.15. */
    private String putWrongFormat() throws Exception {
        var put = client.put("/config", Senml.fixture("config-default"), 0);
        if (!put.code().equals("4.15")) return expect("4.15", put);
        return getConfigIs(Senml.fixture("config-update"));
    }

    /** POST the readings fixture, then GET: the same pack, byte for byte. */
    private String postReadings() throws Exception {
        byte[] want = Senml.fixture("readings");
        var post = client.post("/3303/0", want, DeviceServer.SENML_CBOR);
        if (!post.code().equals("2.04")) return expect("2.04", post);
        var get = client.get("/3303/0", DeviceServer.SENML_CBOR);
        if (!get.code().equals("2.05")) return expect("2.05", get);
        if (get.format() != DeviceServer.SENML_CBOR) return "expected Content-Format 112, got " + get.format();
        if (!Arrays.equals(get.payload(), want)) {
            return "expected " + hex(want) + ", got " + hex(get.payload());
        }
        return null;
    }

    /**
     * Observe, then POST the readings fixture twice: three notifications (the
     * registration's, then one per POST), each a pack that decodes, the last
     * the fixture's bytes.
     */
    private String observe() throws Exception {
        byte[] want = Senml.fixture("readings");
        var got = client.observe("/3303/0", 3, 15_000,
                () -> client.post("/3303/0", want, DeviceServer.SENML_CBOR));
        if (got.size() < 3) return "expected 3 notifications, got " + got.size();
        for (var r : got) {
            if (!r.code().equals("2.05")) return expect("2.05", r);
            SenmlPack.decode(r.payload());
        }
        if (!Arrays.equals(got.get(2).payload(), want)) {
            return "expected the last notification " + hex(want) + ", got " + hex(got.get(2).payload());
        }
        return null;
    }
}
