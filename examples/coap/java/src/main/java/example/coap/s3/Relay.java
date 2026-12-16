package example.coap.s3;

import java.io.IOException;
import java.io.InputStream;
import java.net.InetSocketAddress;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.Executors;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.node.ObjectNode;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

/**
 * Routes S3 notifications by bucket and key prefix, for a store with a single
 * webhook (versitygw). Ceph RGW does this itself: a notification per bucket,
 * filtered by key prefix, each to its own topic's endpoint. Each record goes,
 * on its own, to the first route that matches it.
 */
public final class Relay implements AutoCloseable {
    /** {@code BUCKET[/PREFIX]=URL}. */
    public record Route(String bucket, String prefix, URI target) {
        public static Route parse(String spec) {
            int eq = spec.indexOf('=');
            if (eq < 0) throw new IllegalArgumentException("--route BUCKET[/PREFIX]=URL, not " + spec);
            String left = spec.substring(0, eq);
            int slash = left.indexOf('/');
            String bucket = slash < 0 ? left : left.substring(0, slash);
            String prefix = slash < 0 ? "" : left.substring(slash + 1);
            return new Route(bucket, prefix, URI.create(spec.substring(eq + 1)));
        }

        boolean matches(String b, String key) {
            return bucket.equals(b) && key.startsWith(prefix);
        }
    }

    private static final ObjectMapper JSON = new ObjectMapper();

    private final List<Route> routes;
    private final HttpServer http;
    private final HttpClient client = HttpClient.newBuilder().connectTimeout(Duration.ofSeconds(2)).build();

    public Relay(String host, int port, List<Route> routes) throws IOException {
        this.routes = List.copyOf(routes);
        http = HttpServer.create(new InetSocketAddress(host, port), 128);
        http.setExecutor(Executors.newFixedThreadPool(8));
        http.createContext("/", this::receive);
        http.start();
    }

    public int port() {
        return http.getAddress().getPort();
    }

    private void receive(HttpExchange ex) throws IOException {
        byte[] body;
        try (InputStream in = ex.getRequestBody()) {
            body = in.readAllBytes();
        }
        ex.sendResponseHeaders(200, -1);
        ex.close();
        if (body.length == 0) return;
        JsonNode root;
        try {
            root = JSON.readTree(body);
        } catch (IOException e) {
            return;
        }
        for (JsonNode r : root.path("Records")) {
            String bucket = r.path("s3").path("bucket").path("name").asText();
            String key = java.net.URLDecoder.decode(r.path("s3").path("object").path("key").asText(),
                    java.nio.charset.StandardCharsets.UTF_8);
            for (Route route : routes) {
                if (!route.matches(bucket, key)) continue;
                forward(route.target(), r);
                break;
            }
        }
    }

    private void forward(URI target, JsonNode record) {
        ObjectNode one = JSON.createObjectNode();
        one.putArray("Records").add(record);
        byte[] out;
        try {
            out = JSON.writeValueAsBytes(one);
        } catch (IOException e) {
            return;
        }
        HttpRequest req = HttpRequest.newBuilder(target)
                .timeout(Duration.ofSeconds(5))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofByteArray(out))
                .build();
        client.sendAsync(req, HttpResponse.BodyHandlers.discarding())
                .exceptionally(e -> {
                    System.err.println("relay: " + target + ": " + e.getMessage());
                    return null;
                });
    }

    /** All routes, for the log. */
    public List<String> describe() {
        List<String> out = new ArrayList<>();
        for (Route r : routes) out.add(r.bucket() + "/" + r.prefix() + "* -> " + r.target());
        return out;
    }

    @Override
    public void close() {
        http.stop(0);
    }
}
