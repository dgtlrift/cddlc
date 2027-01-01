// The contract's transports, and the certificates for the secure ones.
//
// Com.AugustCellars.CoAP's DTLS (BouncyCastle) hands each certificate it
// receives to the app through a TlsEvent, and accepts it only when the app
// sets Processed. So the checks are the app's: the chain to the run's CA,
// the dates, and for a server's certificate the URI's host in its
// subjectAltName.
using System.Net;
using Com.AugustCellars.CoAP.DTLS;
using Com.AugustCellars.COSE;
using Org.BouncyCastle.Asn1.X509;
using BcCert = Org.BouncyCastle.X509.X509Certificate;
using TlsCertificate = Org.BouncyCastle.Crypto.Tls.Certificate;

namespace CoapApp;

public sealed record Transport(string Id, string Scheme, bool Secure, int PortOffset, string? Unsupported)
{
    const string NoTcp = "Com.AugustCellars.CoAP has no CoAP over TCP (RFC 8323); its TLS package (0.2) is for an older release";
    const string NoSctp = "Com.AugustCellars.CoAP has no SCTP transport";

    public static readonly Transport[] All =
    {
        new("udp", "coap", false, 0, null),
        new("tcp", "coap+tcp", false, 0, NoTcp),
        new("sctp", "coap+sctp", false, 0, NoSctp),
        new("dtls", "coaps", true, 1, null),
        new("tls", "coaps+tcp", true, 1, NoTcp),
        new("dtls-sctp", "coaps+sctp", true, 1, NoSctp + ", so no DTLS over SCTP (RFC 6083)"),
        new("dtls-group-sctp", "coaps+sctp-group", true, 1, NoSctp + ", no SCTP multicast and no DTLS group keys"),
    };

    public static Transport? ById(string id) => All.FirstOrDefault(t => t.Id == id);

    public static Transport? ByUri(string uri)
    {
        var end = uri.IndexOf("://", StringComparison.Ordinal);
        return end < 0 ? null : All.FirstOrDefault(t => t.Scheme == uri[..end]);
    }
}

public sealed class Pki
{
    public bool Loaded { get; private set; }
    TlsKeyPair? keys;
    BcCert? ca;

    // DIR/NAME.key, DIR/NAME.crt and DIR/ca.crt (pki/make-pki.sh); no DIR, no
    // certificates, and the secure transports are SKIP.
    public static Pki? Load(string? dir, string name)
    {
        var pki = new Pki();
        if (dir == null) return pki;
        string[] files = { Path.Combine(dir, name + ".key"), Path.Combine(dir, name + ".crt"), Path.Combine(dir, "ca.crt") };
        foreach (var f in files)
        {
            if (File.Exists(f)) continue;
            Console.Error.WriteLine($"coap-device: no {f} (make it with pki/make-pki.sh)");
            return null;
        }
        // The library takes a COSE key; ES256 is what its DTLS server looks
        // for to sign with an EC certificate.
        var key = OneKey.FromPkcs8(Pem(files[0], "PRIVATE KEY"));
        key.Add(CoseKeyKeys.Algorithm, AlgorithmValues.ECDSA_256);
        var cert = X509CertificateStructure.GetInstance(Pem(files[1], "CERTIFICATE"));
        var caCert = X509CertificateStructure.GetInstance(Pem(files[2], "CERTIFICATE"));
        pki.keys = new TlsKeyPair(new[] { cert, caCert }, key);
        pki.ca = new BcCert(caCert);
        pki.Loaded = true;
        return pki;
    }

    static byte[] Pem(string path, string label)
    {
        var text = File.ReadAllText(path);
        string begin = $"-----BEGIN {label}-----", end = $"-----END {label}-----";
        int b = text.IndexOf(begin, StringComparison.Ordinal), e = text.IndexOf(end, StringComparison.Ordinal);
        if (b < 0 || e < b) throw new InvalidDataException($"{path}: no {label}");
        return Convert.FromBase64String(text[(b + begin.Length)..e]);
    }

    public TlsKeyPairSet ServerKeys()
    {
        var set = new TlsKeyPairSet();
        set.AddKey(keys!);
        return set;
    }

    public TlsKeyPair ClientKeys => keys!;

    // ECDHE-ECDSA with AES-128-GCM first, then the two CCM_8 suites the
    // library offers by itself (RFC 7252 §9.1.3.3 names
    // TLS_ECDHE_ECDSA_WITH_AES_128_CCM_8). pion/dtls and webrtc-dtls don't
    // offer CCM_8 unless asked to, and the library's own list has nothing
    // else, so without GCM no handshake with the Go or Rust app finds a
    // suite in common.
    static readonly int[] CipherSuites = { 0xC02B, 0xC0AE, 0xC0AF };

    // A DTLS endpoint's handler: the cipher suites, then the peer's certificate, the client's
    // against the CA only, the server's also against `host`.
    public EventHandler<TlsEvent> Verifier(string? host) => (_, e) =>
    {
        if (e.Code == TlsEvent.EventCode.GetCipherSuites)
        {
            e.IntValues = CipherSuites;
            return;
        }
        bool server = e.Code == TlsEvent.EventCode.ServerCertificate;
        if (!server && e.Code != TlsEvent.EventCode.ClientCertificate) return;
        var why = Check(e.Certificate, server ? host : null);
        if (why == null) e.Processed = true;
        else Console.Error.WriteLine($"coap-device: refused the {(server ? "server" : "client")}'s certificate: {why}");
    };

    string? Check(TlsCertificate? chain, string? host)
    {
        var list = chain?.GetCertificateList();
        if (list == null || list.Length == 0) return "no certificate";
        var leaf = new BcCert(list[0]);
        try
        {
            leaf.Verify(ca!.GetPublicKey());
            leaf.CheckValidity();
        }
        catch (Exception e)
        {
            return $"not from this CA ({e.Message})";
        }
        if (host == null) return null;
        // subjectAltName: [type, value] pairs, 2 a DNS name, 7 an IP address.
        var ip = IPAddress.TryParse(host, out var addr) ? addr : null;
        foreach (var o in leaf.GetSubjectAlternativeNames() ?? new List<object>())
        {
            if (o is not System.Collections.IList { Count: 2 } san) continue;
            var value = san[1]?.ToString() ?? "";
            if (ip == null && Convert.ToInt32(san[0]) == 2 && string.Equals(value, host, StringComparison.OrdinalIgnoreCase))
                return null;
            // BouncyCastle gives an IP address as "#" and its bytes in hex.
            if (ip != null && Convert.ToInt32(san[0]) == 7 && value.StartsWith('#') &&
                new IPAddress(Convert.FromHexString(value[1..])).Equals(ip))
                return null;
        }
        return $"{host} isn't in its subjectAltName";
    }
}
