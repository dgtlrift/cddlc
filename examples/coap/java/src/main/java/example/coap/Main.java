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

            The S3 pipeline (s3/README.md; the store's credentials in AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY):
              coap-device s3-gateway  --s3 URL [--host H] [--port P] [--transports LIST] [--pki DIR] [--name NAME]
                                      [--events-port P] [--timeout-ms N] [--keep] [--create-buckets] [S3 OPTIONS]
              coap-device s3-consumer --s3 URL [--host H] [--name NAME] [--events-port P] [--threads N]
                                      [--alert-above X] [--keep] [--create-buckets] [S3 OPTIONS]
              coap-device s3-relay    [--host H] [--events-port P] --route BUCKET[/PREFIX]=URL ...
              coap-device s3-load     --uri URI [--pki DIR] [--clients N] [--seconds S] [--modes separate,observe]
                                      [--max-errors PCT]
              S3 OPTIONS: [--region R] [--requests-bucket B] [--responses-bucket B]
                          [--expire-days N]  (with --create-buckets: the store deletes objects after N days)
                          [--notify URL [--notify-persistent]]  (Ceph: subscribe URL to the bucket's notifications)

            LIST is a comma-separated list of udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp
            (default: all)..
            URI schemes: coap (UDP), coap+tcp, coap+sctp, coaps (DTLS), coaps+tcp (TLS), coaps+sctp,
            coaps+sctp-group.
            --pki DIR holds DIR/NAME.pem and DIR/ca.crt (pki/make-pki.sh); NAME defaults to localhost.
            --port P: coap on P, coaps on P+1 (default 5683; 0 picks free ports).
            An option's value follows it (--port 5683) or joins it with = (--port=5683).
            """;

    private Main() {}

    public static void main(String[] argv) throws Exception {
        System.exit(run(argv));
    }

    static int run(String[] argv) throws Exception {
        if (argv.length == 0) return usage("");
        Args a = new Args(argv);
        if (a.unknown != null) return usage("unknown option " + a.unknown);
        if (a.command == null) return usage("no command");
        return switch (a.command) {
            case "server" -> server(a);
            case "client" -> client(a);
            case "scenario" -> scenario(a);
            case "loopback" -> loopback(a);
            case "load" -> load(a);
            case "transports" -> transports();
            case "capabilities" -> capabilities();
            case "s3-gateway" -> s3Gateway(a);
            case "s3-consumer" -> s3Consumer(a);
            case "s3-relay" -> s3Relay(a);
            case "s3-load" -> s3Load(a);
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

    /**
     * The pipeline's gateway: {@code LISTEN <uri>} per transport, then
     * {@code EVENTS <port>} (where the store's notifications go), then
     * {@code READY}; serves until stdin closes or the process is stopped.
     */
    private static int s3Gateway(Args a) throws Exception {
        if (a.s3 == null) return usage("s3-gateway needs --s3 URL");
        try (example.coap.s3.Store store = new example.coap.s3.Store(a.s3, a.region)) {
            if (a.createBuckets) {
                store.ensureBucket(a.requestsBucket);
                store.ensureBucket(a.responsesBucket);
                if (a.expireDays > 0) {
                    store.expire(a.requestsBucket, a.expireDays);
                    store.expire(a.responsesBucket, a.expireDays);
                }
            }
            List<Transport> serve = new ArrayList<>();
            for (Transport t : a.transportsOr("udp")) {
                String skip = skipReason(t, a.pki());
                if (skip != null) System.out.println("SKIP " + t.id + ": " + skip);
                else serve.add(t);
            }
            try (S3Gateway g = new S3Gateway(a.name, a.host, a.port, serve, a.pki(), store, a.requestsBucket,
                    a.responsesBucket, a.eventsPort, a.timeoutMillis, a.keep)) {
                for (String u : g.uris()) System.out.println("LISTEN " + u);
                System.out.println("EVENTS " + g.eventsPort());
                // Ceph: this gateway's own notification, for its own prefix.
                if (a.notify != null) {
                    store.subscribe(a.responsesBucket, a.name + "/", "coap-gateway-" + a.name, a.notify,
                            a.notifyPersistent);
                    System.out.println("SUBSCRIBED " + a.responsesBucket + "/" + a.name + "/ -> " + a.notify);
                }
                awaitStop(a);
            }
        }
        return 0;
    }

    /** The pipeline's consumer: {@code EVENTS <port>}, {@code READY}, then serves. */
    private static int s3Consumer(Args a) throws Exception {
        if (a.s3 == null) return usage("s3-consumer needs --s3 URL");
        try (example.coap.s3.Store store = new example.coap.s3.Store(a.s3, a.region);
             S3Consumer c = new S3Consumer(a.name, store, a.requestsBucket, a.responsesBucket, a.host, a.eventsPort,
                     a.threads, a.alertAbove, a.keep)) {
            System.out.println("EVENTS " + c.eventsPort());
            // Ceph: one notification for every consumer, to their Service.
            if (a.notify != null) {
                if (a.createBuckets) {
                    store.ensureBucket(a.requestsBucket);
                    if (a.expireDays > 0) store.expire(a.requestsBucket, a.expireDays);
                }
                store.subscribe(a.requestsBucket, "", "coap-consumers", a.notify, a.notifyPersistent);
                System.out.println("SUBSCRIBED " + a.requestsBucket + " -> " + a.notify);
            }
            awaitStop(a);
        }
        return 0;
    }

    /** Routes a single-webhook store's notifications (versitygw) as Ceph's topics would. */
    private static int s3Relay(Args a) throws Exception {
        if (a.routes.isEmpty()) return usage("s3-relay needs --route BUCKET[/PREFIX]=URL");
        List<example.coap.s3.Relay.Route> routes = new ArrayList<>();
        for (String r : a.routes) routes.add(example.coap.s3.Relay.Route.parse(r));
        try (example.coap.s3.Relay relay = new example.coap.s3.Relay(a.host, a.eventsPort, routes)) {
            for (String d : relay.describe()) System.out.println("ROUTE " + d);
            System.out.println("EVENTS " + relay.port());
            awaitStop(a);
        }
        return 0;
    }

    /** The {@code /s3} phases against the gateway at --uri: a LOAD line per mode. */
    private static int s3Load(Args a) throws Exception {
        if (a.uri == null) return usage("s3-load needs --uri");
        S3Load load = new S3Load(a.uri, a.pki(), a.clients, a.seconds, a.timeoutMillis);
        boolean ok = true;
        for (String mode : a.modes.split(",")) {
            mode = mode.trim();
            if (!S3Load.MODES.contains(mode)) return usage("unknown mode '" + mode + "' " + S3Load.MODES);
            LoadTest.Result r = load.run(mode, a.maxErrors / 100);
            System.out.println(r.line() + " result=" + (r.pass() ? "PASS" : "FAIL"));
            System.out.flush();
            ok &= r.pass();
        }
        return ok ? 0 : 1;
    }

    /** Prints READY, then waits for stdin to close (unless --detach) or the process to be stopped. */
    private static void awaitStop(Args a) throws InterruptedException {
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
        // The S3 pipeline.
        URI s3;
        String region = "us-east-1";
        String requestsBucket = "coap-requests";
        String responsesBucket = "coap-responses";
        String name = defaultName();
        int eventsPort = 8080;
        int threads = 16;
        double alertAbove = 30.0;
        boolean keep;
        boolean createBuckets;
        int expireDays;
        URI notify;
        boolean notifyPersistent;
        String modes = String.join(",", S3Load.MODES);
        final List<String> routes = new ArrayList<>();
        private boolean transportsGiven;
        final List<String> rest = new ArrayList<>();
        /** The first option this doesn't know, if any. */
        String unknown;
        private Pki pki;
        private boolean pkiLoaded;

        /** Options go before or after the command. */
        Args(String[] argv) {
            argv = splitEquals(argv);
            for (int i = 0; i < argv.length; i++) {
                String s = argv[i];
                switch (s) {
                    case "--host" -> host = argv[++i];
                    case "--port" -> port = Integer.parseInt(argv[++i]);
                    case "--transports" -> {
                        transports = argv[++i];
                        transportsGiven = true;
                    }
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
                    case "--s3" -> s3 = URI.create(argv[++i]);
                    case "--region" -> region = argv[++i];
                    case "--requests-bucket" -> requestsBucket = argv[++i];
                    case "--responses-bucket" -> responsesBucket = argv[++i];
                    case "--name" -> name = argv[++i];
                    case "--events-port" -> eventsPort = Integer.parseInt(argv[++i]);
                    case "--threads" -> threads = Integer.parseInt(argv[++i]);
                    case "--alert-above" -> alertAbove = Double.parseDouble(argv[++i]);
                    case "--keep" -> keep = true;
                    case "--create-buckets" -> createBuckets = true;
                    case "--notify" -> notify = URI.create(argv[++i]);
                    case "--notify-persistent" -> notifyPersistent = true;
                    case "--modes" -> modes = argv[++i];
                    case "--route" -> routes.add(argv[++i]);
                    case "--expire-days" -> expireDays = Integer.parseInt(argv[++i]);
                    default -> {
                        if (s.startsWith("--")) {
                            if (unknown == null) unknown = s;
                        } else if (command == null) command = s;
                        else rest.add(s);
                    }
                }
            }
        }

        /** {@code --opt=value} as {@code --opt value}. */
        static String[] splitEquals(String[] argv) {
            List<String> out = new ArrayList<>();
            for (String s : argv) {
                int eq = s.indexOf('=');
                if (s.startsWith("--") && eq > 2) {
                    out.add(s.substring(0, eq));
                    out.add(s.substring(eq + 1));
                } else {
                    out.add(s);
                }
            }
            return out.toArray(String[]::new);
        }

        List<Transport> transports() {
            List<Transport> out = new ArrayList<>();
            for (String id : transports.split(",")) {
                if (!id.isBlank()) out.add(Transport.byId(id.trim()));
            }
            return out;
        }

        /** --transports if given, else {@code fallback}. */
        List<Transport> transportsOr(String fallback) {
            if (!transportsGiven) transports = fallback;
            return transports();
        }

        /** A pod's name (a StatefulSet's gateway-0) where there is one. */
        private static String defaultName() {
            String h = System.getenv("HOSTNAME");
            return h == null || h.isBlank() ? "local" : h;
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
