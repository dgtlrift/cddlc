package example.coap;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.HexFormat;
import java.util.Map;

import org.eclipse.californium.cose.AlgorithmID;
import org.eclipse.californium.oscore.HashMapCtxDB;
import org.eclipse.californium.oscore.OSCoreCtx;

/**
 * OSCORE (RFC 8613) security contexts, from {@code DIR/oscore.conf}, which
 * {@code pki/make-pki.sh DIR oscore} writes:
 *
 * <pre>
 * master_secret=&lt;hex&gt;
 * master_salt=&lt;hex&gt;
 * server_id_base=80
 * clients=64
 * </pre>
 *
 * Client {@code i} (1 to {@code clients}) has Sender ID {@code i}, one byte;
 * the server's Sender ID toward it is {@code server_id_base + i}. Every Sender
 * ID is distinct, as RFC 8613 §3.3 requires among contexts that share a master
 * secret and salt, so no two contexts derive the same Sender Key.
 * AES-CCM-16-64-128 and HKDF-SHA-256, the defaults.
 */
public final class Oscore {
    private final byte[] masterSecret;
    private final byte[] masterSalt;
    private final int serverIdBase;
    private final int clients;

    private Oscore(byte[] masterSecret, byte[] masterSalt, int serverIdBase, int clients) {
        this.masterSecret = masterSecret;
        this.masterSalt = masterSalt;
        this.serverIdBase = serverIdBase;
        this.clients = clients;
    }

    /** The server's Sender ID toward client {@code i}. */
    private byte[] serverId(int i) {
        return new byte[] {(byte) (serverIdBase + i)};
    }

    /** Null when there's no {@code DIR/oscore.conf}. */
    public static Oscore load(Path dir) throws Exception {
        if (dir == null) return null;
        Path f = dir.resolve("oscore.conf");
        if (!Files.isReadable(f)) return null;
        Map<String, String> kv = new HashMap<>();
        for (String line : Files.readAllLines(f)) {
            int eq = line.indexOf('=');
            if (eq > 0 && !line.startsWith("#")) kv.put(line.substring(0, eq).trim(), line.substring(eq + 1).trim());
        }
        HexFormat hex = HexFormat.of();
        return new Oscore(hex.parseHex(kv.get("master_secret")), hex.parseHex(kv.getOrDefault("master_salt", "")),
                Integer.parseInt(kv.getOrDefault("server_id_base", "80"), 16),
                Integer.parseInt(kv.getOrDefault("clients", "64")));
    }

    public int clients() {
        return clients;
    }

    private OSCoreCtx ctx(byte[] secret, boolean client, byte[] sender, byte[] recipient) throws Exception {
        return new OSCoreCtx(secret, client, AlgorithmID.AES_CCM_16_64_128, sender, recipient,
                AlgorithmID.HKDF_HMAC_SHA_256, 32, masterSalt, null, 4096);
    }

    /** A server's contexts: one per client ID. */
    public HashMapCtxDB serverDb() throws Exception {
        HashMapCtxDB db = new HashMapCtxDB();
        for (int i = 1; i <= clients; i++) db.addContext(ctx(masterSecret, false, serverId(i), new byte[] {(byte) i}));
        return db;
    }

    /**
     * Client {@code id}'s context, for requests to {@code uri}. With
     * {@code wrongSecret}, a context the server can't decrypt: the load test's
     * check that a server refuses it.
     */
    public HashMapCtxDB clientDb(String uri, int id, boolean wrongSecret) throws Exception {
        byte[] secret = masterSecret.clone();
        if (wrongSecret) secret[0] ^= 0x5a;
        OSCoreCtx c = ctx(secret, true, new byte[] {(byte) id}, serverId(id));
        // A server remembers the sequence numbers it has seen from an ID, so
        // a later load test (another run, or another app's) mustn't start
        // over at 0: it starts from the clock, 10,000 numbers a second, above
        // what an earlier run could have used. (It wraps every ~2.3 days.)
        c.setSenderSeq((int) ((System.currentTimeMillis() / 1000) % 200_000) * 10_000);
        HashMapCtxDB db = new HashMapCtxDB();
        db.addContext(uri, c);
        return db;
    }
}
