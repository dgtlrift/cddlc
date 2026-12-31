// The fixtures, the Content-Formats, and the generated codec's entry points
// as the rest of the app uses them.
using System.Formats.Cbor;
using CoapDevice;

namespace CoapApp;

public static class Formats
{
    public const int TextPlain = 0;
    public const int LinkFormat = 40;
    public const int Cbor = 60;
    public const int SenmlCbor = 112;
}

public static class Model
{
    // ../schema/fixtures, or $COAP_FIXTURES (what run.sh sets on a remote host).
    public static byte[]? Fixture(string name)
    {
        var dir = Environment.GetEnvironmentVariable("COAP_FIXTURES");
        if (string.IsNullOrEmpty(dir)) dir = Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "schema", "fixtures");
        var path = Path.Combine(dir, name + ".cbor");
        if (File.Exists(path)) return File.ReadAllBytes(path);
        Console.Error.WriteLine($"coap-device: no fixture {Path.GetFullPath(path)}");
        return null;
    }

    public static string Hex(byte[] b) => Convert.ToHexString(b).ToLowerInvariant();

    // A value's CBOR, from its generated Encode.
    public static byte[] Encode(Action<CborWriter> encode)
    {
        var w = new CborWriter(CborConformanceMode.Lax);
        encode(w);
        return w.Encode();
    }

    public static byte[] Encode(SenmlPack p) => Encode(p.Encode);
    public static byte[] Encode(DeviceConfig c) => Encode(c.Encode);
    public static byte[] Encode(DeviceStats s) => Encode(s.Encode);

    // The generated FromCbor decodes all of the bytes, or throws: a
    // CborDecodeException that says where and why, for bytes that don't
    // decode and for a value that breaks a constraint (interval .le 3600).
    public static bool TryDecode<T>(Func<byte[], T> fromCbor, byte[] data, out T? value, out string why)
    {
        try
        {
            value = fromCbor(data);
            why = "";
            return true;
        }
        catch (Exception e) when (e is CborContentException or CborValidationException or InvalidOperationException
                                      or FormatException or OverflowException)
        {
            value = default;
            why = e.Message;
            return false;
        }
    }

    public static string? Check(int format, byte[] payload)
    {
        string why;
        bool ok = format switch
        {
            Formats.SenmlCbor => TryDecode(SenmlPack.FromCbor, payload, out _, out why),
            Formats.Cbor => TryDecode(DeviceConfig.FromCbor, payload, out _, out why),
            _ => (why = "") == "",
        };
        return ok ? null : why;
    }

    // A temperature record: {0: name, 6: time, 2: celsius}. cddlc turns
    // senml-record's optional value choice into one class per alternative
    // (SenmlRecordAlt1 has no value, Alt2 a numeric one, Alt3 a string, ...),
    // and SenmlRecord is the choice between them. A `number` is a long or a
    // double.
    public static SenmlRecordAlt2 Temperature(string name, double celsius, long time) =>
        new() { Name = name, Time = time, Value = celsius };

    public static byte[] InitialPack()
    {
        var r = Temperature("temp", 21.0, 0);
        r.BaseName = "urn:dev:ow:10e2073a01080063:";
        r.BaseUnit = "Cel";
        var p = new SenmlPack();
        p.Items.Add(new SenmlRecord.Alt2(r));
        return Encode(p);
    }
}
