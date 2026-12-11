package example.coap;

import java.net.URI;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.List;
import java.util.concurrent.CountDownLatch;

import example.coap.model.DeviceConfig;
import example.coap.model.SenmlPack;

/** The contract's command line (examples/coap/README.md). */
public final class Main {
    private static final String USAGE = """
            usage:
              coap-device server     [--host H] [--port P] [--transports LIST] [--pki DIR] [--node NAME] [--tick-ms N] [--detach]
                                     [--mcast GROUP:PORT --mcast-if IFACE]
              coap-device client     --uri URI [--pki DIR] [--node NAME] COMMAND
                  get-readings | post-readings | get-config | put-config [FIXTURE] | observe [--count N] | discover
              coap-device scenario   --uri URI [--pki DIR] [--node NAME]
              coap-device loopback   [--transports LIST] [--pki DIR] [--node NAME]
              coap-device load       --uri URI [--pki DIR] [--node NAME] [--clients N] [--seconds S] [--rate R] [--max-errors PCT]
                                     [--features LIST] [--mcast GROUP:PORT --mcast-if IFACE]
              coap-device transports
              coap-device capabilities

            LIST is a comma-separated list of udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp
            (default: all)..
            URI schemes: coap (UDP), coap+tcp, coap+sctp, coaps (DTLS), coaps+tcp (TLS), coaps+sctp,
            coaps+sctp-group.
            --pki DIR holds DIR/NAME.pem and DIR/ca.crt (pki/make-pki.sh); NAME defaults to localhost.
            --port P: coap on P, coaps on P+1 (default 5683; 0 picks free ports).
            """;

    private Main() {}

    public static void main(String[] argv) throws Exception {
        System.exit(run(argv));
    }

    static int run(String[] argv) throws Exception {
        if (argv.length == 0) return usage("");
        Args a = new Args(argv);
        if (a.command == null) return usage("no command");
        return switch (a.command) {
            case "server" -> server(a);
            case "client" -> client(a);
            case "scenario" -> scenario(a);
            case "loopback" -> loopback(a);
            case "load" -> load(a);
            case "transports" -> transports();
            case "capabilities" -> capabilities();
            default -> usage("unknown command '" + a.command + "'");
        };
    }

    private static int usage(String why) {
        if (!why.isEmpty()) System.err.println("coap-device: " + why);
        System.err.print(USAGE);
        return 2;
    }

    /** One line per transport: {@code udp yes} or {@code sctp no <why>}. */
    /**
     * What this app does beyond the scenario, as a server and as a load-test
     * client: {@code <role> <feature> yes} or {@code <role> <feature> no <why>}.
     * run.sh runs a load-test phase when the client and the server both have it.
     */
    private static int capabilities() {
        for (String role : List.of("server", "client")) {
            for (String f : LoadTest.FEATURES) System.out.println(role + " " + f + " yes");
        }
        return 0;
    }

    private static int transports() {
        for (Transport t : Transport.values()) {
            System.out.println(t.id + (t.unsupported == null ? " yes" : " no " + t.unsupported));
        }
        return 0;
    }

    /**
     * Prints {@code LISTEN <uri>} for each transport, then {@code READY}, and
     * serves until stdin closes or the process is stopped. A transport it
     * can't serve is a {@code SKIP} line.
     */
    private static int server(Args a) throws Exception {
        Pki pki = a.pki();
        List<Transport> serve = new ArrayList<>();
        for (Transport t : a.transports()) {
            String skip = skipReason(t, pki);
            if (skip != null) System.out.println("SKIP " + t.id + ": " + skip);
            else serve.add(t);
        }
        try (DeviceServer s = new DeviceServer(a.host, a.port, serve, pki, a.tickMillis, Oscore.load(a.pkiDir),
                Multicast.parse(a.mcast, a.mcastIf))) {
            for (String u : s.uris()) System.out.println("LISTEN " + u);
            System.out.println("READY");
            System.out.flush();
            CountDownLatch stop = new CountDownLatch(1);
            Runtime.getRuntime().addShutdownHook(new Thread(stop::countDown));
            Thread stdin = new Thread(() -> {
                try {
                    while (System.in.read() >= 0) { /* until EOF */ }
                } catch (Exception ignored) {
                    // closed
                }
                stop.countDown();
            });
            stdin.setDaemon(true);
            if (!a.detach) stdin.start();
            stop.await();
        }
        return 0;
    }

    private static String skipReason(Transport t, Pki pki) {
        if (t.unsupported != null) return t.unsupported;
        if (t.secure && pki == null) return "no certificates (--pki DIR)";
        return null;
    }

    private static int client(Args a) throws Exception {
        if (a.uri == null || a.rest.isEmpty()) return usage("client needs --uri and a command");
        try (DeviceClient c = new DeviceClient(a.uri, a.pki(), a.timeoutMillis)) {
            String cmd = a.rest.get(0);
            DeviceClient.Reply r;
            switch (cmd) {
                case "discover" -> {
                    c.discover().forEach(System.out::println);
                    return 0;
                }
                case "get-readings" -> r = c.get("/3303/0", DeviceServer.SENML_CBOR);
                case "get-config" -> r = c.get("/config", DeviceServer.CBOR);
                case "post-readings" -> r = c.post("/3303/0", Senml.fixture("readings"), DeviceServer.SENML_CBOR);
                case "put-config" -> r = c.put("/config",
                        Senml.fixture(a.rest.size() > 1 ? a.rest.get(1) : "config-update"), DeviceServer.CBOR);
                case "observe" -> {
                    for (var n : c.observe("/3303/0", a.count, a.timeoutMillis * a.count, null)) print(n);
                    return 0;
                }
                default -> {
                    return usage("unknown client command '" + cmd + "'");
                }
            }
            print(r);
            return r.code().startsWith("2.") ? 0 : 1;
        }
    }

    /** A response's code, then its payload decoded with the generated types. */
    private static void print(DeviceClient.Reply r) {
        System.out.println(r.code());
        if (r.payload() == null || r.payload().length == 0) return;
        try {
            switch (r.format()) {
                case DeviceServer.SENML_CBOR -> System.out.println(SenmlPack.decode(r.payload()));
                case DeviceServer.CBOR -> System.out.println(DeviceConfig.decode(r.payload()));
                default -> System.out.println(r.text());
            }
        } catch (IllegalArgumentException e) {
            System.out.println(HexFormat.of().formatHex(r.payload()) + " (" + e.getMessage() + ")");
        }
    }

    private static int scenario(Args a) throws Exception {
        if (a.uri == null) return usage("scenario needs --uri");
        Transport t = Transport.byScheme(a.uri);
        String skip = skipReason(t, a.pki());
        if (skip != null) {
            System.out.println("SKIP " + t.id + ": " + skip);
            return 0;
        }
        try (DeviceClient c = new DeviceClient(a.uri, a.pki(), a.timeoutMillis)) {
            return new Scenario(c, System.out, t.id).run() ? 0 : 1;
        }
    }

    /**
     * The load test against the server at --uri: one LOAD line (requests,
     * errors, requests per second, latency percentiles), and exit 0 when the
     * error rate is at most --max-errors percent.
     */
    private static int load(Args a) throws Exception {
        if (a.uri == null) return usage("load needs --uri");
        Transport t = Transport.byScheme(a.uri);
        String skip = skipReason(t, a.pki());
        if (skip != null) {
            System.out.println("SKIP " + t.id + ": " + skip);
            return 0;
        }
        java.util.Set<String> features = new java.util.LinkedHashSet<>();
        for (String f : a.features.split(",")) {
            if (f.isBlank()) continue;
            if (!LoadTest.FEATURES.contains(f.trim())) return usage("unknown feature '" + f + "' " + LoadTest.FEATURES);
            features.add(f.trim());
        }
        boolean ok = true;
        for (LoadTest.Result r : new LoadTest(a.uri, a.pki(), a.clients, a.seconds, a.rate, a.timeoutMillis, features,
                Oscore.load(a.pkiDir), Multicast.parse(a.mcast, a.mcastIf)).run(t, a.maxErrors / 100)) {
            // Each LOAD line says whether it passed: one run prints a line per phase.
            System.out.println(r.line().startsWith("LOAD ") ? r.line() + " result=" + (r.pass() ? "PASS" : "FAIL") : r.line());
            System.out.flush();
            ok &= r.pass();
        }
        return ok ? 0 : 1;
    }

    /** Its own server, on free ports, and its own client, over each transport. */
    private static int loopback(Args a) throws Exception {
        Pki pki = a.pki();
        boolean ok = true;
        for (Transport t : a.transports()) {
            String skip = skipReason(t, pki);
            if (skip != null) {
                System.out.println("SKIP " + t.id + ": " + skip);
                continue;
            }
            try (DeviceServer s = new DeviceServer("127.0.0.1", 0, List.of(t), pki, a.tickMillis);
                 DeviceClient c = new DeviceClient(URI.create(s.uris().get(0)), pki, a.timeoutMillis)) {
                ok &= new Scenario(c, System.out, t.id).run();
            }
        }
        return ok ? 0 : 1;
    }

    /** The options every command takes. */
    static final class Args {
        String command;
        String host = "127.0.0.1";
        int port = 5683;
        String transports = "udp,tcp,sctp,dtls,tls,dtls-sctp,dtls-group-sctp";
        Path pkiDir;
        String node = "localhost";
        URI uri;
        int count = 3;
        long tickMillis = 0;
        long timeoutMillis = 10_000;
        boolean detach;
        int clients = 8;
        double seconds = 10;
        double rate;
        double maxErrors = 0.1;
        String features = String.join(",", LoadTest.FEATURES);
        String mcast;
        String mcastIf;
        final List<String> rest = new ArrayList<>();
        private Pki pki;
        private boolean pkiLoaded;

        /** Options go before or after the command. */
        Args(String[] argv) {
            for (int i = 0; i < argv.length; i++) {
                String s = argv[i];
                switch (s) {
                    case "--host" -> host = argv[++i];
                    case "--port" -> port = Integer.parseInt(argv[++i]);
                    case "--transports" -> transports = argv[++i];
                    case "--pki" -> pkiDir = Path.of(argv[++i]);
                    case "--node" -> node = argv[++i];
                    case "--uri" -> uri = URI.create(argv[++i]);
                    case "--count" -> count = Integer.parseInt(argv[++i]);
                    case "--tick-ms" -> tickMillis = Long.parseLong(argv[++i]);
                    case "--timeout-ms" -> timeoutMillis = Long.parseLong(argv[++i]);
                    case "--detach" -> detach = true;
                    case "--clients" -> clients = Integer.parseInt(argv[++i]);
                    case "--seconds" -> seconds = Double.parseDouble(argv[++i]);
                    case "--rate" -> rate = Double.parseDouble(argv[++i]);
                    case "--max-errors" -> maxErrors = Double.parseDouble(argv[++i]);
                    case "--features" -> features = argv[++i];
                    case "--mcast" -> mcast = argv[++i];
                    case "--mcast-if" -> mcastIf = argv[++i];
                    default -> {
                        if (command == null) command = s;
                        else rest.add(s);
                    }
                }
            }
        }

        List<Transport> transports() {
            List<Transport> out = new ArrayList<>();
            for (String id : transports.split(",")) {
                if (!id.isBlank()) out.add(Transport.byId(id.trim()));
            }
            return out;
        }

        Pki pki() throws Exception {
            if (!pkiLoaded) {
                pki = Pki.load(pkiDir, node);
                pkiLoaded = true;
            }
            return pki;
        }
    }
}
