// The contract's scenario (examples/coap/README.md), against one server. Each
// step prints one line: PASS <transport> <step>, or FAIL with why.
using CoapDevice;

namespace CoapApp;

public sealed class Scenario
{
    readonly Client c;
    readonly string label;
    int failed;

    Scenario(Client c, string label)
    {
        this.c = c;
        this.label = label;
    }

    public static bool Run(Client c, string label)
    {
        var s = new Scenario(c, label);
        s.Step("discover", s.Discover);
        s.Step("put-config default", () => s.PutConfig("config-default", Formats.Cbor, "2.04", "config-default"));
        s.Step("put-config update", () => s.PutConfig("config-update", Formats.Cbor, "2.04", "config-update"));
        // interval 7200 breaks `.le 3600`: 4.00, and the configuration stays as it was.
        s.Step("put-config constraint", () => s.PutConfig("config-invalid", Formats.Cbor, "4.00", "config-update"));
        // CBOR sent as text/plain: 4.15, unchanged.
        s.Step("put-config content-format", () => s.PutConfig("config-default", Formats.TextPlain, "4.15", "config-update"));
        s.Step("post-readings", s.PostReadings);
        s.Step("observe", s.Observe);
        return s.failed == 0;
    }

    // A step's outcome: null when it passed, else what was expected and what came back.
    void Step(string name, Func<string?> fn)
    {
        string? why;
        try
        {
            why = fn();
        }
        catch (Exception e)
        {
            why = e.Message;
        }
        if (why == null)
        {
            Console.WriteLine($"PASS {label} {name}");
        }
        else
        {
            failed++;
            Console.WriteLine($"FAIL {label} {name}: {why}");
        }
        Console.Out.Flush();
    }

    static string? Expect(string code, Reply r)
    {
        if (r.Code == code) return null;
        var why = $"expected {code}, got {r.Code}";
        if (r.Code.StartsWith('4') && r.Payload.Length > 0) why += $" ({r.Text})";
        return why;
    }

    static string? SameBytes(string what, byte[] want, byte[] got) =>
        want.AsSpan().SequenceEqual(got) ? null : $"expected {what}{Model.Hex(want)}, got {Model.Hex(got)}";

    string? Discover()
    {
        var links = c.Discover();
        foreach (var want in new[] { "/3303/0", "/config" })
        {
            if (!links.Contains(want)) return $"expected {want} in /.well-known/core, got [{string.Join(" ", links)}]";
        }
        return null;
    }

    // GET /config: the fixture's bytes, and a configuration that decodes.
    string? ConfigIs(string name)
    {
        var want = Model.Fixture(name);
        if (want == null) return $"no fixture {name}";
        var get = c.Get("/config", Formats.Cbor);
        if (Expect("2.05", get) is { } why) return why;
        if (get.Format != Formats.Cbor) return $"expected Content-Format 60, got {get.Format}";
        if (SameBytes("", want, get.Payload) is { } diff) return diff;
        return Model.TryDecode(DeviceConfig.FromCbor, get.Payload, out _, out var err) ? null : err;
    }

    // PUT a fixture with a Content-Format, expecting `code`; then GET: `after`.
    string? PutConfig(string name, int format, string code, string after)
    {
        var body = Model.Fixture(name);
        if (body == null) return $"no fixture {name}";
        return Expect(code, c.Put("/config", body, format)) ?? ConfigIs(after);
    }

    // POST the readings fixture, then GET: the same pack, byte for byte.
    string? PostReadings()
    {
        var want = Model.Fixture("readings");
        if (want == null) return "no fixture readings";
        if (Expect("2.04", c.Post("/3303/0", want, Formats.SenmlCbor)) is { } why) return why;
        var get = c.Get("/3303/0", Formats.SenmlCbor);
        if (Expect("2.05", get) is { } why2) return why2;
        if (get.Format != Formats.SenmlCbor) return $"expected Content-Format 112, got {get.Format}";
        return SameBytes("", want, get.Payload);
    }

    // Observe, then POST the readings fixture after each notification but the
    // last: three notifications, each a pack that decodes, the last the
    // fixture's bytes.
    string? Observe()
    {
        var want = Model.Fixture("readings");
        if (want == null) return "no fixture readings";
        var got = c.Observe("/3303/0", 3, 15000, () => c.Post("/3303/0", want, Formats.SenmlCbor));
        if (got.Count < 3) return $"expected 3 notifications, got {got.Count}";
        foreach (var r in got)
        {
            if (Expect("2.05", r) is { } why) return why;
            if (!Model.TryDecode(SenmlPack.FromCbor, r.Payload, out _, out var err)) return err;
        }
        return SameBytes("the last notification ", want, got[2].Payload);
    }
}
