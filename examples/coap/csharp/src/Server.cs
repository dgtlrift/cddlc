// The contract's server: /3303/0 (SenML readings: GET, Observe, POST),
// /config (GET, PUT) and /stats (GET), over UDP and DTLS. The library serves
// /.well-known/core from the resources' attributes, and handles Observe:
// Changed() sends each observer a notification, made by the GET handler.
using System.Collections.Concurrent;
using System.Net;
using System.Net.Sockets;
using Com.AugustCellars.CoAP;
using Com.AugustCellars.CoAP.DTLS;
using Com.AugustCellars.CoAP.Net;
using Com.AugustCellars.CoAP.Server;
using Com.AugustCellars.CoAP.Server.Resources;
using Com.AugustCellars.COSE;
using CoapDevice;

namespace CoapApp;

// The device's state. The library runs handlers on its thread pool, so it's
// behind a lock.
public sealed class Device
{
    readonly object gate = new();
    byte[] pack = Model.InitialPack();
    byte[] config;
    ulong posts, puts;

    public Device(byte[] config) => this.config = config;

    public byte[] Pack { get { lock (gate) return pack; } }
    public byte[] Config { get { lock (gate) return config; } }
    public void SetPack(byte[] b) { lock (gate) { pack = b; posts++; } }
    public void SetConfig(byte[] b) { lock (gate) { config = b; puts++; } }
    public void Tick(byte[] b) { lock (gate) pack = b; }
    public DeviceStats Stats() { lock (gate) return new DeviceStats { Posts = posts, Puts = puts }; }
}

// What the three resources share: the checks the contract asks for, and the
// mapping from the generated decoder's errors to response codes.
public abstract class DeviceResource : Resource
{
    protected readonly Device device;
    readonly int format;

    protected DeviceResource(string name, Device device, int format, string title) : base(name)
    {
        this.device = device;
        this.format = format;
        Attributes.Title = title;
        Attributes.AddContentType(format);
    }

    // 4.06 when the client accepts only a format this resource doesn't serve.
    protected bool Acceptable(CoapExchange ex)
    {
        int accept = ex.Request.Accept;
        if (accept < 0 || accept == format) return true;
        ex.Respond(StatusCode.NotAcceptable);
        return false;
    }

    // GET: the stored value, decoded and encoded again, so the bytes a client
    // reads are the generated encoder's. The library sends a body larger
    // than a block block-wise (Block2).
    protected void Get<T>(CoapExchange ex, byte[] stored, Func<byte[], T> fromCbor, Func<T, byte[]> encode)
    {
        if (!Acceptable(ex)) return;
        if (!Model.TryDecode(fromCbor, stored, out var value, out var why))
        {
            ex.Respond(StatusCode.InternalServerError, why, Formats.TextPlain);
            return;
        }
        ex.Respond(StatusCode.Content, encode(value!), format);
    }

    // PUT or POST: decoded first, so a value that doesn't decode, or breaks a
    // constraint, never reaches the device's state. 4.15 for another format,
    // 4.00 with the decoder's message.
    protected bool Accept<T>(CoapExchange ex, Func<byte[], T> fromCbor, Action<byte[]> store)
    {
        if (ex.Request.ContentFormat != format)
        {
            ex.Respond(StatusCode.UnsupportedMediaType);
            return false;
        }
        var body = ex.Request.Payload ?? Array.Empty<byte>();
        if (!Model.TryDecode(fromCbor, body, out _, out var why))
        {
            ex.Respond(StatusCode.BadRequest, why, Formats.TextPlain);
            return false;
        }
        store(body);
        ex.Respond(StatusCode.Changed);
        return true;
    }
}

public sealed class Readings : DeviceResource
{
    public Readings(Device d) : base("0", d, Formats.SenmlCbor, "Temperature") => Observable = true;

    protected override void DoGet(CoapExchange ex) => Get(ex, device.Pack, SenmlPack.FromCbor, Model.Encode);

    protected override void DoPost(CoapExchange ex)
    {
        if (Accept(ex, SenmlPack.FromCbor, device.SetPack)) Changed();
    }
}

public sealed class ConfigResource : DeviceResource
{
    public ConfigResource(Device d) : base("config", d, Formats.Cbor, "Device configuration") { }

    protected override void DoGet(CoapExchange ex) => Get(ex, device.Config, DeviceConfig.FromCbor, Model.Encode);
    protected override void DoPut(CoapExchange ex) => Accept(ex, DeviceConfig.FromCbor, device.SetConfig);
}

// /stats: a device-stats map, for the load test's duplicate check.
public sealed class Stats : DeviceResource
{
    public Stats(Device d) : base("stats", d, Formats.Cbor, "Requests processed") { }

    protected override void DoGet(CoapExchange ex)
    {
        if (Acceptable(ex)) ex.Respond(StatusCode.Content, Model.Encode(device.Stats()), Formats.Cbor);
    }
}

public sealed class DeviceServer : IDisposable
{
    readonly CoapServer server;
    readonly Readings readings;
    readonly Device device;
    readonly Timer? ticker;
    long ticks;

    DeviceServer(CoapServer server, Device device, int tickMs)
    {
        this.server = server;
        this.device = device;
        readings = new Readings(device);
        var parent = new Resource("3303") { Visible = false };
        parent.Add(readings);
        server.Add(parent);
        server.Add(new ConfigResource(device));
        server.Add(new Stats(device));
        if (tickMs > 0) ticker = new Timer(_ => Tick(), null, tickMs, tickMs);
    }

    // One endpoint per transport, on P (coap) and P+1 (coaps), or on free
    // ports for 0. LISTEN URIs go into `uris`.
    public static DeviceServer? Start(string host, int basePort, IEnumerable<Transport> transports, Pki pki,
                                      List<string> uris, int tickMs)
    {
        var config = Model.Fixture("config-default");
        if (config == null) return null;
        var server = new CoapServer(Config.Make());
        var s = new DeviceServer(server, new Device(config), tickMs);
        uris.Clear();
        foreach (var t in transports)
        {
            int port = basePort != 0 ? basePort + t.PortOffset : FreePort();
            // By port, on every address: the library's UDPChannel takes an
            // IPEndPoint too, but it treats a second endpoint on the same
            // address as the same socket, whatever its port, and won't start
            // it ("Cannot open the same address twice").
            IEndPoint ep;
            if (t.Secure)
            {
                var dtls = new DTLSEndPoint(pki.ServerKeys(), new KeySet(), port, Config.Make());
                dtls.TlsEventHandler += pki.Verifier(null);
                KeepSessions(dtls);
                ep = dtls;
            }
            else
            {
                ep = new CoAPEndPoint(port, Config.Make());
            }
            server.AddEndPoint(ep);
            uris.Add($"{t.Scheme}://{(host.Contains(':') ? $"[{host}]" : host)}:{port}");
        }
        try
        {
            server.Start();
        }
        catch (Exception e)
        {
            Console.Error.WriteLine($"coap-device: can't listen on {host}: {e.Message}");
            return null;
        }
        return s;
    }

    // Two things a DTLS endpoint needs for a block-wise POST. The DTLS
    // channel sends a response only on the session its request came in on, and drops it silently when the response has none. The
    // library's block-wise layer makes its 2.31 Continue (Block1) with
    // Response.CreateResponse, which leaves the session out, so no block-wise
    // POST over DTLS got past its first block. Each peer's session, kept from
    // its requests, goes into any response that has none.
    static void KeepSessions(CoAPEndPoint ep)
    {
        var sessions = new ConcurrentDictionary<EndPoint, ISession>();
        ep.ReceivingRequest += (_, e) =>
        {
            var r = e.Message;
            // The DTLS channel doesn't say which local address a datagram
            // came to, so a request's Destination is null, and the block-wise
            // layer's Block1 check (Request.IsMulticast) throws on it. The
            // executor drops the exception, and the request goes unanswered.
            r.Destination ??= ep.LocalEndPoint;
            if (r.Source != null && r.Session != null) sessions[r.Source] = r.Session;
        };
        ep.SendingResponse += (_, e) =>
        {
            var r = e.Message;
            if (r.Session == null && r.Destination != null && sessions.TryGetValue(r.Destination, out var session))
                r.Session = session;
        };
    }

    // A UDP port the system says is free. (A small race; fine for tests.)
    static int FreePort()
    {
        using var u = new UdpClient(new IPEndPoint(IPAddress.Any, 0));
        return ((IPEndPoint)u.Client.LocalEndPoint!).Port;
    }

    // The simulated sensor (--tick-ms): a new reading every tick, notified to
    // observers. Off by default, so nothing but a client changes the readings.
    // A real device reads its sensor here, or wherever a new value arrives.
    void Tick()
    {
        var n = Interlocked.Increment(ref ticks);
        var p = new SenmlPack();
        p.Items.Add(new SenmlRecord.Alt2(Model.Temperature("temp", 21.0 + n % 8 * 0.25, n)));
        device.Tick(Model.Encode(p));
        readings.Changed();
    }

    public void Dispose()
    {
        ticker?.Dispose();
        server.Stop();
        server.Dispose();
    }
}

public static class Config
{
    // 512-byte blocks: libcoap 4.3.5b answers a client that asks for smaller
    // blocks part-way through a transfer with 4.00 (see ../c/src/main.c).
    public static ICoapConfig Make() => new CoapConfig { DefaultBlockSize = 512, MaxMessageSize = 1024 };
}
