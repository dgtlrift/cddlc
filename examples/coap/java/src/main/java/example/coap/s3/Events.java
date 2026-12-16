package example.coap.s3;

import java.io.IOException;
import java.io.InputStream;
import java.net.InetSocketAddress;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.Consumer;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

/**
 * An HTTP endpoint for S3 bucket notifications: the JSON event records that
 * Ceph RGW pushes to a topic's HTTP endpoint, versitygw to its webhook, and
 * AWS to SNS. Each "object created" record goes to the handler.
 *
 * <p>It answers 200 at once and handles the records on its own threads, so a
 * slow handler doesn't hold up the store's notification queue. A notification
 * can come more than once (delivery is at least once), so handlers must be
 * idempotent.
 */
public final class Events implements AutoCloseable {
    /** One object-created record: the bucket and the (decoded) key. */
    public record Created(String bucket, String key) {}

    private static final ObjectMapper JSON = new ObjectMapper();

    private final HttpServer http;
    private final ExecutorService work;

    /**
     * @param port the port to listen on (0 picks one)
     * @param threads how many records are handled at once
     */
    public Events(String host, int port, int threads, Consumer<Created> handler) throws IOException {
        work = Executors.newFixedThreadPool(threads, r -> {
            Thread t = new Thread(r, "s3-event");
            t.setDaemon(true);
            return t;
        });
        http = HttpServer.create(new InetSocketAddress(host, port), 128);
        http.setExecutor(Executors.newFixedThreadPool(4));
        http.createContext("/", ex -> receive(ex, handler));
        http.start();
    }

    public int port() {
        return http.getAddress().getPort();
    }

    private void receive(HttpExchange ex, Consumer<Created> handler) throws IOException {
        byte[] body;
        try (InputStream in = ex.getRequestBody()) {
            body = in.readAllBytes();
        }
        List<Created> created = List.of();
        int status = 200;
        try {
            created = parse(body);
        } catch (IOException e) {
            status = 400;
        }
        ex.sendResponseHeaders(status, -1);
        ex.close();
        for (Created c : created) {
            work.execute(() -> {
                try {
                    handler.accept(c);
                } catch (RuntimeException e) {
                    System.err.println("s3 event " + c + ": " + e);
                }
            });
        }
    }

    /**
     * The object-created records in a notification. Anything else (deletes,
     * versitygw's test event, an empty body) yields none.
     */
    public static List<Created> parse(byte[] json) throws IOException {
        List<Created> out = new ArrayList<>();
        if (json.length == 0) return out;
        JsonNode root = JSON.readTree(json);
        for (JsonNode r : root.path("Records")) {
            if (!r.path("eventName").asText().contains("ObjectCreated")) continue;
            String bucket = r.path("s3").path("bucket").path("name").asText();
            String key = r.path("s3").path("object").path("key").asText();
            if (bucket.isEmpty() || key.isEmpty()) continue;
            // S3 event keys are URL-encoded, with '+' for a space.
            out.add(new Created(bucket, URLDecoder.decode(key, StandardCharsets.UTF_8)));
        }
        return out;
    }

    @Override
    public void close() {
        http.stop(0);
        work.shutdownNow();
    }
}
