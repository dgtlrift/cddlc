package example.coap.s3;

import java.net.URI;
import java.time.Duration;

import software.amazon.awssdk.core.sync.RequestBody;
import software.amazon.awssdk.http.urlconnection.UrlConnectionHttpClient;
import software.amazon.awssdk.regions.Region;
import software.amazon.awssdk.services.s3.S3Client;
import software.amazon.awssdk.services.s3.model.BucketAlreadyOwnedByYouException;
import software.amazon.awssdk.services.s3.model.NoSuchKeyException;

/**
 * The pipeline's object store: any S3 API (Ceph RGW, versitygw, AWS S3).
 *
 * <p>Credentials come from the AWS SDK's usual places: {@code AWS_ACCESS_KEY_ID}
 * and {@code AWS_SECRET_ACCESS_KEY}, or a profile. Paths are path-style
 * ({@code http://host/bucket/key}), which Ceph and versitygw expect.
 */
public final class Store implements AutoCloseable {
    /** {@code application/cbor}, on every object the pipeline writes. */
    public static final String CBOR = "application/cbor";

    private final S3Client s3;

    /** @param endpoint the S3 API's URL, or null for AWS's own */
    public Store(URI endpoint, String region) {
        var b = S3Client.builder()
                .region(Region.of(region))
                .forcePathStyle(true)
                .httpClientBuilder(UrlConnectionHttpClient.builder()
                        .connectionTimeout(Duration.ofSeconds(5))
                        .socketTimeout(Duration.ofSeconds(30)));
        if (endpoint != null) b.endpointOverride(endpoint);
        s3 = b.build();
    }

    public void put(String bucket, String key, byte[] cbor) {
        s3.putObject(r -> r.bucket(bucket).key(key).contentType(CBOR), RequestBody.fromBytes(cbor));
    }

    /** The object's bytes, or null if there is none. */
    public byte[] get(String bucket, String key) {
        try {
            return s3.getObjectAsBytes(r -> r.bucket(bucket).key(key)).asByteArray();
        } catch (NoSuchKeyException e) {
            return null;
        }
    }

    public void delete(String bucket, String key) {
        s3.deleteObject(r -> r.bucket(bucket).key(key));
    }

    /** Creates the bucket unless it's there already. */
    public void ensureBucket(String bucket) {
        try {
            s3.createBucket(r -> r.bucket(bucket));
        } catch (BucketAlreadyOwnedByYouException e) {
            // there already
        } catch (software.amazon.awssdk.services.s3.model.S3Exception e) {
            if (e.statusCode() != 409) throw e;
        }
    }

    @Override
    public void close() {
        s3.close();
    }
}
