package example.coap;

import java.nio.file.Files;
import java.nio.file.Path;
import java.security.PrivateKey;
import java.security.cert.Certificate;
import java.security.cert.X509Certificate;

import javax.net.ssl.SSLContext;

import org.eclipse.californium.elements.util.SslContextUtil;

/**
 * This node's key and certificate, and the CA it trusts, from the PEM files
 * {@code pki/make-pki.sh} writes: {@code DIR/NAME.pem} (key, certificate, CA)
 * and {@code DIR/ca.crt}.
 */
public final class Pki {
    private final SslContextUtil.Credentials credentials;
    private final Certificate[] trusted;

    private Pki(SslContextUtil.Credentials credentials, Certificate[] trusted) {
        this.credentials = credentials;
        this.trusted = trusted;
    }

    /** {@code null} when {@code dir} is null: only the clear-text transports work then. */
    public static Pki load(Path dir, String name) throws Exception {
        if (dir == null) return null;
        Path pem = dir.resolve(name + ".pem");
        Path ca = dir.resolve("ca.crt");
        for (Path p : new Path[] {pem, ca}) {
            if (!Files.isReadable(p)) {
                throw new IllegalArgumentException("no " + p + " (make it with pki/make-pki.sh)");
            }
        }
        return new Pki(SslContextUtil.loadCredentials(pem.toString()),
                SslContextUtil.loadTrustedCertificates(ca.toString()));
    }

    static Pki require(Pki pki, Transport t) {
        if (pki == null) throw new IllegalArgumentException(t.id + " needs certificates: --pki DIR");
        return pki;
    }

    PrivateKey privateKey() {
        return credentials.getPrivateKey();
    }

    X509Certificate[] chain() {
        return credentials.getCertificateChain();
    }

    Certificate[] trusted() {
        return trusted;
    }

    SSLContext sslContext() throws Exception {
        return SslContextUtil.createSSLContext("node", privateKey(), chain(), trusted);
    }
}
