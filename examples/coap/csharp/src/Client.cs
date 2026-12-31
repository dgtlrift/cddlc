// A client for one server URI: a request at a time, over UDP or DTLS. Each
// client has its own endpoint (socket), so a DTLS client has its own session.
using System.Collections.Concurrent;
using Com.AugustCellars.CoAP;
using Com.AugustCellars.CoAP.DTLS;
using Com.AugustCellars.CoAP.Net;

namespace CoapApp;

// A response: its code as "2.05", its Content-Format (-1 for none) and payload.
public sealed record Reply(string Code, int Format, byte[] Payload)
{
    public static Reply From(Response? r) =>
        r == null
            ? new Reply("timeout", -1, Array.Empty<byte>())
            : new Reply($"{r.Code >> 5}.{r.Code & 31:D2}", r.HasOption(OptionType.ContentFormat) ? r.ContentFormat : -1,
                        r.Payload ?? Array.Empty<byte>());

    public string Text => System.Text.Encoding.UTF8.GetString(Payload);
}

public sealed class Client : IDisposable
{
    readonly Uri baseUri;
    readonly IEndPoint endpoint;
    readonly int timeoutMs;
    readonly ICoapConfig config = Config.Make();

    Client(Uri baseUri, IEndPoint endpoint, int timeoutMs)
    {
        this.baseUri = baseUri;
        this.endpoint = endpoint;
        this.timeoutMs = timeoutMs;
    }

    public static Client? Open(string uri, Pki pki, int timeoutMs, out string why)
    {
        why = "";
        var t = Transport.ByUri(uri);
        if (t == null || t.Unsupported != null)
        {
            why = t == null ? $"unknown URI scheme in {uri}" : t.Unsupported!;
            return null;
        }
        if (!Uri.TryCreate(uri, UriKind.Absolute, out var u))
        {
            why = $"not a URI: {uri}";
            return null;
        }
        IEndPoint ep;
        if (t.Secure)
        {
            if (!pki.Loaded)
            {
                why = "no certificates (--pki DIR)";
                return null;
            }
            var dtls = new DTLSClientEndPoint(pki.ClientKeys, 0, Config.Make());
            dtls.TlsEventHandler += pki.Verifier(u.Host.Trim('[', ']'));
            ep = dtls;
        }
        else
        {
            ep = new CoAPEndPoint(0, Config.Make());
        }
        ep.Start();
        return new Client(u, ep, timeoutMs);
    }

    Request NewRequest(Method method, string path)
    {
        var r = new Request(method) { URI = new Uri(baseUri, path), EndPoint = endpoint };
        return r;
    }

    Reply Send(Request r)
    {
        r.Send(endpoint);
        return Reply.From(r.WaitForResponse(timeoutMs));
    }

    public Reply Get(string path, int accept)
    {
        var r = NewRequest(Method.GET, path);
        r.Accept = accept;
        return Send(r);
    }

    public Reply Post(string path, byte[] body, int format) => Send(WithBody(NewRequest(Method.POST, path), body, format));
    public Reply Put(string path, byte[] body, int format) => Send(WithBody(NewRequest(Method.PUT, path), body, format));

    static Request WithBody(Request r, byte[] body, int format)
    {
        r.SetPayload(body, format);
        return r;
    }

    // /.well-known/core's links, as their paths.
    public List<string> Discover()
    {
        var r = Get("/.well-known/core", Formats.LinkFormat);
        if (r.Code != "2.05") return new List<string>();
        return LinkFormat.Parse(r.Text).Select(l => l.Uri).ToList();
    }

    // Observes `path` until `count` notifications (the first response
    // included) or the timeout, calling `after` after each but the last; then
    // deregisters (RFC 7641 §3.6).
    public List<Reply> Observe(string path, int count, int timeoutMs, Action? after)
    {
        var got = new BlockingCollection<Response>();
        var r = NewRequest(Method.GET, path);
        r.Accept = Formats.SenmlCbor;
        r.MarkObserve();
        // The library's observe layer keeps notifications in order through
        // the request's relation (CoapClient.Observe makes one the same way).
        var relation = new CoapObserveRelation(r, endpoint, config);
        r.Respond += (_, e) =>
        {
            lock (relation)
            {
                if (relation.Orderer.IsNew(e.Response)) got.Add(e.Response);
            }
        };
        r.Send(endpoint);
        var replies = new List<Reply>();
        var deadline = DateTime.UtcNow.AddMilliseconds(timeoutMs);
        while (replies.Count < count)
        {
            var left = (int)(deadline - DateTime.UtcNow).TotalMilliseconds;
            if (left <= 0 || !got.TryTake(out var resp, left)) break;
            replies.Add(Reply.From(resp));
            if (replies.Count < count) after?.Invoke();
        }
        // The deregistration: a GET with Observe 1 and the same token. Not
        // the relation's ProactiveCancel, which copies the options but not
        // the URI's scheme, so a DTLS endpoint refuses it ("Schema is
        // incorrect for the end point").
        relation.Reconnect = false;
        r.IsCancelled = true;
        var cancel = NewRequest(Method.GET, path);
        cancel.Accept = Formats.SenmlCbor;
        cancel.Token = r.Token;
        cancel.MarkObserveCancel();
        Send(cancel);
        return replies;
    }

    public void Dispose()
    {
        endpoint.Stop();
        endpoint.Dispose();
    }
}
