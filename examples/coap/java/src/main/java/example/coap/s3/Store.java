package example.coap.s3;

import java.net.URI;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

import software.amazon.awssdk.core.sync.RequestBody;
import software.amazon.awssdk.http.urlconnection.UrlConnectionHttpClient;
import software.amazon.awssdk.regions.Region;
import software.amazon.awssdk.services.s3.S3Client;
import software.amazon.awssdk.services.s3.model.BucketAlreadyOwnedByYouException;
import software.amazon.awssdk.services.s3.model.Event;
import software.amazon.awssdk.services.s3.model.ExpirationStatus;
import software.amazon.awssdk.services.s3.model.LifecycleRule;
import software.amazon.awssdk.services.s3.model.NoSuchKeyException;
import software.amazon.awssdk.services.s3.model.TopicConfiguration;
import software.amazon.awssdk.services.sns.SnsClient;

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
    private final URI endpoint;
    private final String region;

    /** @param endpoint the S3 API's URL, or null for AWS's own */
    public Store(URI endpoint, String region) {
        this.endpoint = endpoint;
        this.region = region;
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

    /**
     * Has the store delete the bucket's objects {@code days} after they're
     * written (a lifecycle rule; Ceph's RGW runs it once a day). The pipeline's
     * objects are only needed until the device has its answer.
     */
    public void expire(String bucket, int days) {
        s3.putBucketLifecycleConfiguration(r -> r.bucket(bucket).lifecycleConfiguration(l -> l.rules(
                LifecycleRule.builder().id("coap-expire").status(ExpirationStatus.ENABLED)
                        .filter(f -> f.prefix("")).expiration(e -> e.days(days)).build())));
    }

    /**
     * Has the store push a notification to {@code target} for each object
     * created in {@code bucket} under {@code prefix}: Ceph RGW's bucket
     * notifications, an SNS topic with a {@code push-endpoint} and an S3
     * notification on the bucket. Idempotent: a service calls it each time it
     * starts. Other notifications on the bucket are kept.
     *
     * @param id the topic's and the notification's name, one per subscriber
     * @param persistent queue notifications in the store and retry them (Ceph's
     *     persistent topics), rather than send each one before the PUT returns
     */
    public void subscribe(String bucket, String prefix, String id, URI target, boolean persistent) {
        String arn;
        try (SnsClient sns = sns()) {
            arn = sns.createTopic(r -> r.name(id).attributes(Map.of(
                    "push-endpoint", target.toString(),
                    "persistent", Boolean.toString(persistent)))).topicArn();
        }
        var t = TopicConfiguration.builder().id(id).topicArn(arn).events(Event.S3_OBJECT_CREATED);
        if (!prefix.isEmpty()) {
            // "prefix", not FilterRuleName.PREFIX ("Prefix"): Ceph's RGW takes only
            // the lower case, AWS either.
            t.filter(f -> f.key(k -> k.filterRules(r -> r.name("prefix").value(prefix))));
        }
        List<TopicConfiguration> all = new ArrayList<>();
        for (TopicConfiguration c : s3.getBucketNotificationConfiguration(r -> r.bucket(bucket))
                .topicConfigurations()) {
            if (!id.equals(c.id())) all.add(c);
        }
        all.add(t.build());
        s3.putBucketNotificationConfiguration(r -> r.bucket(bucket)
                .notificationConfiguration(n -> n.topicConfigurations(all)));
    }

    private SnsClient sns() {
        var b = SnsClient.builder()
                .region(Region.of(region))
                .httpClientBuilder(UrlConnectionHttpClient.builder()
                        .connectionTimeout(Duration.ofSeconds(5))
                        .socketTimeout(Duration.ofSeconds(30)));
        if (endpoint != null) b.endpointOverride(endpoint);
        return b.build();
    }

    @Override
    public void close() {
        s3.close();
    }
}
