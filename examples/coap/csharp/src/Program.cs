// The contract's command line (examples/coap/README.md).
using System.Globalization;
using CoapApp;
using CoapDevice;

const string Usage = """
usage:
  coap-device server     [--host H] [--port P] [--transports LIST] [--pki DIR] [--node NAME] [--tick-ms N] [--detach]
  coap-device client     --uri URI [--pki DIR] [--node NAME] COMMAND
      get-readings | post-readings | get-config | put-config [FIXTURE] | observe [--count N] | discover
  coap-device scenario   --uri URI [--pki DIR] [--node NAME]
  coap-device loopback   [--transports LIST] [--pki DIR] [--node NAME]
  coap-device transports
  coap-device capabilities

LIST is a comma-separated list of udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp
(default: all). URI schemes: coap (UDP), coap+tcp, coap+sctp, coaps (DTLS),
coaps+tcp (TLS), coaps+sctp, coaps+sctp-group.
--pki DIR holds DIR/NAME.key, DIR/NAME.crt and DIR/ca.crt (pki/make-pki.sh);
NAME defaults to localhost. --port P: coap on P, coaps on P+1 (default 5683;
0 picks free ports).
""";

// What this app does beyond the scenario, as a server and as a load-test
// client: "<role> <feature> yes" or "<role> <feature> no <why>". run.sh runs a
// load-test phase when both sides have it.
const string NoLoadClient = "no the C# app has no load-test client yet";
string[] capabilities =
{
    "server con yes",
    "server non yes",
    "server observe yes",
    "server dedup yes",
    "server block yes",
    "server multicast no the C# server doesn't join a multicast group yet",
    "server oscore no the C# server has no OSCORE contexts yet",
    $"client con {NoLoadClient}",
    $"client non {NoLoadClient}",
    $"client observe {NoLoadClient}",
    $"client dedup {NoLoadClient}",
    $"client block {NoLoadClient}",
    $"client multicast {NoLoadClient}",
    $"client oscore {NoLoadClient}",
};

var a = new Args();
if (args.Length == 0 || !a.Parse(args)) return Fail();
Com.AugustCellars.CoAP.Log.LogManager.Level = Environment.GetEnvironmentVariable("COAP_LOG_LEVEL") == "debug"
    ? Com.AugustCellars.CoAP.Log.LogLevel.Debug
    : Com.AugustCellars.CoAP.Log.LogLevel.None;
var pki = Pki.Load(a.PkiDir, a.Node);
if (pki == null) return Fail();

// Exit, not return: the library's threads would keep the process running.
var rc = a.Command switch
{
    "transports" => Transports(),
    "capabilities" => Capabilities(),
    "server" => Server(),
    "client" => ClientCommand(),
    "scenario" => ScenarioCommand(),
    "loopback" => Loopback(),
    null => Fail("no command"),
    _ => Fail("unknown command"),
};
Console.Out.Flush();
Environment.Exit(rc);
return rc;

int Transports()
{
    foreach (var t in Transport.All) Console.WriteLine(t.Unsupported == null ? $"{t.Id} yes" : $"{t.Id} no {t.Unsupported}");
    return 0;
}

int Capabilities()
{
    foreach (var line in capabilities) Console.WriteLine(line);
    return 0;
}

int Fail(string? why = null)
{
    if (why != null) Console.Error.WriteLine($"coap-device: {why}");
    Console.Error.Write(Usage);
    return 2;
}

string? SkipReason(Transport t) =>
    t.Unsupported ?? (t.Secure && !pki!.Loaded ? "no certificates (--pki DIR)" : null);

List<Transport>? TransportList(string list)
{
    var ts = new List<Transport>();
    foreach (var id in list.Split(',', StringSplitOptions.RemoveEmptyEntries))
    {
        var t = Transport.ById(id);
        if (t == null)
        {
            Console.Error.WriteLine($"coap-device: unknown transport '{id}'");
            return null;
        }
        ts.Add(t);
    }
    return ts;
}

// Prints LISTEN <uri> for each transport, then READY, and serves until stdin
// closes or the process is stopped.
int Server()
{
    var ts = TransportList(a.Transports);
    if (ts == null) return Fail();
    var serve = new List<Transport>();
    foreach (var t in ts)
    {
        if (SkipReason(t) is { } why) Console.WriteLine($"SKIP {t.Id}: {why}");
        else serve.Add(t);
    }
    var uris = new List<string>();
    using var server = DeviceServer.Start(a.Host, a.Port, serve, pki!, uris, a.TickMs);
    if (server == null) return 1;
    foreach (var u in uris) Console.WriteLine($"LISTEN {u}");
    Console.WriteLine("READY");
    Console.Out.Flush();
    var stop = new ManualResetEventSlim();
    Console.CancelKeyPress += (_, e) => { e.Cancel = true; stop.Set(); };
    AppDomain.CurrentDomain.ProcessExit += (_, _) => stop.Set();
    if (!a.Detach)
    {
        new Thread(() =>
        {
            var stdin = Console.OpenStandardInput();
            var buf = new byte[256];
            while (stdin.Read(buf, 0, buf.Length) > 0) { }
            stop.Set();
        }) { IsBackground = true }.Start();
    }
    stop.Wait();
    return 0;
}

// A response's code, then its payload: CBOR as hex (with the decoder's
// message if it doesn't decode), anything else as text.
void Show(Reply r)
{
    Console.WriteLine(r.Code);
    if (r.Payload.Length == 0) return;
    if (r.Format is Formats.SenmlCbor or Formats.Cbor)
    {
        var why = Model.Check(r.Format, r.Payload);
        Console.WriteLine(why == null ? Model.Hex(r.Payload) : $"{Model.Hex(r.Payload)} ({why})");
    }
    else
    {
        Console.WriteLine(r.Text);
    }
}

int ClientCommand()
{
    if (a.Uri == null || a.Rest.Count == 0) return Fail("client needs --uri and a command");
    var cmd = a.Rest[0];
    byte[]? body = null;
    if (cmd == "post-readings" && (body = Model.Fixture("readings")) == null) return 1;
    if (cmd == "put-config" && (body = Model.Fixture(a.Rest.Count > 1 ? a.Rest[1] : "config-update")) == null) return 1;
    using var c = Client.Open(a.Uri, pki!, a.TimeoutMs, out var why);
    if (c == null)
    {
        Console.Error.WriteLine($"coap-device: {why}");
        return 1;
    }
    switch (cmd)
    {
        case "discover":
            Console.WriteLine(string.Join(" ", c.Discover()));
            return 0;
        case "observe":
            var n = Math.Max(1, a.Count);
            foreach (var r in c.Observe("/3303/0", n, a.TimeoutMs * n, null)) Show(r);
            return 0;
    }
    Reply reply;
    switch (cmd)
    {
        case "get-readings": reply = c.Get("/3303/0", Formats.SenmlCbor); break;
        case "get-config": reply = c.Get("/config", Formats.Cbor); break;
        case "post-readings": reply = c.Post("/3303/0", body!, Formats.SenmlCbor); break;
        case "put-config": reply = c.Put("/config", body!, Formats.Cbor); break;
        default: return Fail("unknown client command");
    }
    Show(reply);
    return reply.Code.StartsWith('2') ? 0 : 1;
}

int ScenarioCommand()
{
    if (a.Uri == null) return Fail("scenario needs --uri");
    var t = Transport.ByUri(a.Uri);
    if (t == null) return Fail("unknown URI scheme");
    if (SkipReason(t) is { } skip)
    {
        Console.WriteLine($"SKIP {t.Id}: {skip}");
        return 0;
    }
    using var c = Client.Open(a.Uri, pki!, a.TimeoutMs, out var why);
    if (c == null)
    {
        Console.WriteLine($"FAIL {t.Id} discover: {why}");
        return 1;
    }
    return Scenario.Run(c, t.Id) ? 0 : 1;
}

// Its own server, on free ports, and its own client, in one process, over
// each transport.
int Loopback()
{
    var ts = TransportList(a.Transports);
    if (ts == null) return Fail();
    bool ok = true;
    foreach (var t in ts)
    {
        if (SkipReason(t) is { } skip)
        {
            Console.WriteLine($"SKIP {t.Id}: {skip}");
            continue;
        }
        var uris = new List<string>();
        using var server = DeviceServer.Start("127.0.0.1", 0, new[] { t }, pki!, uris, 0);
        string why = "the server didn't start";
        using var c = server == null ? null : Client.Open(uris[0], pki!, a.TimeoutMs, out why);
        if (c == null)
        {
            Console.WriteLine($"FAIL {t.Id} discover: {why}");
            ok = false;
            continue;
        }
        ok = Scenario.Run(c, t.Id) && ok;
    }
    return ok ? 0 : 1;
}

sealed class Args
{
    public string? Command;
    public string Host = "127.0.0.1";
    public int Port = 5683;
    public string Transports = "udp,tcp,sctp,dtls,tls,dtls-sctp,dtls-group-sctp";
    public string? PkiDir;
    public string Node = "localhost";
    public string? Uri;
    public int Count = 3;
    public int TickMs;
    public int TimeoutMs = 10000;
    public bool Detach;
    public readonly List<string> Rest = new();

    // Options go before or after the command.
    public bool Parse(string[] argv)
    {
        for (int i = 0; i < argv.Length; i++)
        {
            var s = argv[i];
            if (s == "--detach")
            {
                Detach = true;
                continue;
            }
            if (!s.StartsWith("--"))
            {
                if (Command == null) Command = s;
                else Rest.Add(s);
                continue;
            }
            if (i + 1 >= argv.Length)
            {
                Console.Error.WriteLine($"coap-device: {s} needs a value");
                return false;
            }
            var v = argv[++i];
            switch (s)
            {
                case "--host": Host = v; break;
                case "--transports": Transports = v; break;
                case "--pki": PkiDir = v; break;
                case "--node": Node = v; break;
                case "--uri": Uri = v; break;
                case "--port" or "--count" or "--tick-ms" or "--timeout-ms":
                    if (!int.TryParse(v, NumberStyles.None, CultureInfo.InvariantCulture, out var n))
                    {
                        Console.Error.WriteLine($"coap-device: {s}: '{v}' isn't a number");
                        return false;
                    }
                    if (s == "--port") Port = n;
                    else if (s == "--count") Count = n;
                    else if (s == "--tick-ms") TickMs = n;
                    else TimeoutMs = n;
                    break;
                default:
                    Console.Error.WriteLine($"coap-device: unknown option {s}");
                    return false;
            }
        }
        return true;
    }
}
