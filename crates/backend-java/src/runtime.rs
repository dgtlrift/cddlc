//! The `Cddl` runtime class emitted into every generated Java package: the
//! format-neutral value model, type-checked conversions, and the codec for the
//! selected format and flavor.

/// The value model and checks, shared by every format. `@@FORMAT@@` is the
/// format's name.
pub const COMMON: &str = r#"/**
 * Runtime support for the generated types: the format-neutral value model,
 * type-checked conversions and the @@FORMAT@@ codec.
 *
 * <p>Every generated type converts to and from a raw value: {@code null},
 * {@link Boolean}, {@link Long} or {@link BigInteger}, {@link Double} (or
 * {@link F32} when written), {@link String}, {@code byte[]}, {@link Tagged},
 * a {@code Map<String, Object>} in member order, or a {@code List<Object>}.
 */
public final class Cddl {
    private Cddl() {}

    /** A CDDL {@code nil}: CBOR or JSON null. */
    public enum Null { NULL }

    /** A tagged value in the value model. */
    public record Tagged(long tag, Object value) {}

    /** A float written at float32 width. */
    public record F32(float value) {}

    /** A float16 member's value, written as a CBOR float16 (dgtlrift/cddlc#137). */
    public record F16(float value) {}

    private static final BigInteger TWO_64 = BigInteger.ONE.shiftLeft(64);

    // ── Java values to raw ─────────────────────────────────────────────────────

    /** An unsigned 64-bit integer held in a long (as {@link Long#toUnsignedString}). */
    public static Object uint(long v) {
        return v >= 0 ? (Object) v : new BigInteger(Long.toUnsignedString(v));
    }

    public static Object integer(long v) { return v; }

    public static Object f32(float v) { return new F32(v); }

    public static Object f16(float v) { return new F16(v); }

    /** {@code v}'s IEEE 754 half-precision bits, rounded to nearest even. */
    static int halfBits(float v) {
        int f = Float.floatToRawIntBits(v);
        int sign = (f >>> 16) & 0x8000;
        int exp = (f >>> 23) & 0xff, mant = f & 0x7fffff;
        if (exp == 0xff) return sign | 0x7c00 | (mant != 0 ? 0x200 : 0);
        int e = exp - 127 + 15;
        if (e >= 0x1f) return sign | 0x7c00;
        if (e <= 0) {
            if (e < -10) return sign;
            mant |= 0x800000;
            int shift = 14 - e;
            int h = mant >>> shift, rem = mant & ((1 << shift) - 1), half = 1 << (shift - 1);
            if (rem > half || (rem == half && (h & 1) == 1)) h++;
            return sign | h;
        }
        int h = (e << 10) | (mant >>> 13), rem = mant & 0x1fff;
        if (rem > 0x1000 || (rem == 0x1000 && (h & 1) == 1)) h++;
        return sign | h;
    }

    public static Object f64(double v) { return v; }

    public static Object bool(boolean v) { return v; }

    // ── Raw to Java values, each type checked ──────────────────────────────────

    /** A choice of primitive types: the first alternative that reads {@code raw}. */
    @SafeVarargs
    public static Object choice(Object raw, String at, java.util.function.Function<Object, Object>... alts) {
        List<String> attempts = new ArrayList<>();
        for (java.util.function.Function<Object, Object> alt : alts) {
            try {
                return alt.apply(raw);
            } catch (IllegalArgumentException e) {
                attempts.add(e.getMessage()); // and try the next alternative
            }
        }
        DecodeError e = new DecodeError("one of " + at + "'s alternatives", diag(raw));
        e.attempts = attempts;
        throw e;
    }

    // ── Decode errors that say where and why (dgtlrift/cddlc#164) ──────────────

    /**
     * A decode error: the path from the root to the item that failed
     * ({@code $.readings[1].value}), its byte offset when known, the item found
     * (diagnostic notation) and what was expected. A constraint error is a value
     * of the right type that the schema doesn't allow.
     */
    public static final class DecodeError extends IllegalArgumentException {
        /** From the root: {@code .name}, {@code [1]}, {@code ["a b"]} steps. */
        public String path = "$";
        /** The byte offset of the item at {@link #path}, if known. */
        public Integer offset;
        public String found;
        public final String expected;
        public boolean constraint;
        public List<String> attempts = new ArrayList<>();

        public DecodeError(String expected, String found) {
            super(expected);
            this.expected = expected;
            this.found = found;
        }

        @Override
        public String getMessage() {
            return path + ": expected " + expected + (found == null ? "" : ", found " + found);
        }
    }

    /** Runs {@code f} a step below where the decoder is: an error in it is at {@code step}. */
    public static <T> T step(String step, java.util.function.Supplier<T> f) {
        try {
            return f.get();
        } catch (DecodeError e) {
            e.path = "$" + step + e.path.substring(1);
            throw e;
        }
    }

    /**
     * Which items of a record each member takes, when the array's length
     * doesn't say (dgtlrift/cddlc#134): in order, greedily, with backtracking,
     * as CDDL matches a group. {@code bounds}: each member's fewest and most
     * items (-1: no most). {@code fit}: whether item {@code i} decodes as
     * member {@code m}. Returns each member's count, then -1; or, when no
     * assignment fits, the furthest item no member takes ({@code n} when there
     * are too few) in the last slot.
     */
    public static int[] match(int[][] bounds, int n, java.util.function.BiPredicate<Integer, Integer> fit) {
        int[] out = new int[bounds.length + 1];
        int need = 0;
        for (int[] b : bounds) need += b[0];
        if (n < need) {
            out[bounds.length] = n;
            return out;
        }
        java.util.Map<Long, Boolean> memo = new java.util.HashMap<>();
        java.util.function.BiPredicate<Integer, Integer> fits = (m, i) -> {
            long key = ((long) m << 32) | i;
            Boolean v = memo.get(key);
            if (v == null) {
                v = fit.test(m, i);
                memo.put(key, v);
            }
            return v;
        };
        int[] stuck = {0};
        boolean ok = matchStep(0, 0, bounds, n, fits, out, stuck);
        out[bounds.length] = ok ? -1 : stuck[0];
        return out;
    }

    private static boolean matchStep(int m, int i, int[][] bounds, int n,
            java.util.function.BiPredicate<Integer, Integer> fits, int[] counts, int[] stuck) {
        if (m == bounds.length) {
            if (i == n) return true;
            stuck[0] = Math.max(stuck[0], i);
            return false;
        }
        int after = 0;
        for (int k = m + 1; k < bounds.length; k++) after += bounds[k][0];
        int cap = n - i - after;
        if (bounds[m][1] >= 0 && bounds[m][1] < cap) cap = bounds[m][1];
        int run = 0;
        while (run < cap && fits.test(m, i + run)) run++;
        if (run < bounds[m][0]) {
            stuck[0] = Math.max(stuck[0], i + run);
            return false;
        }
        for (int k = run; k >= bounds[m][0]; k--) {
            counts[m] = k;
            if (matchStep(m + 1, i + k, bounds, n, fits, counts, stuck)) return true;
        }
        return false;
    }

    /** A record's item that no member takes, at {@code $[i]}. */
    public static DecodeError unmatched(int i, String want, Object v) {
        DecodeError e = new DecodeError(want, diag(v));
        e.path = "$[" + i + "]";
        return e;
    }

    /** A repeated group's members, read as one record: an error at its member
     *  {@code [m]} is at {@code [base + m]}, the member's index in the array. */
    public static <T> T inGroup(int base, java.util.function.Supplier<T> f) {
        try {
            return f.get();
        } catch (DecodeError e) {
            java.util.regex.Matcher m = java.util.regex.Pattern.compile("^\\$\\[([0-9]+)\\]").matcher(e.path);
            e.path = m.find()
                ? "$[" + (base + Integer.parseInt(m.group(1))) + "]" + e.path.substring(m.end())
                : "$[" + base + "]" + e.path.substring(1);
            throw e;
        }
    }

    /** A constraint the value breaks, at the member {@code step}. */
    public static DecodeError violated(String step, String message, Object value) {
        DecodeError e = new DecodeError(message, diag(value));
        e.path = "$" + step;
        e.constraint = true;
        return e;
    }

    /** An other entry's key, read by {@code read}: one of another type is a member
     *  the map doesn't have, as in a struct (dgtlrift/cddlc#318). */
    public static <T> T otherKey(java.util.function.Supplier<T> read, Object value, String expected) {
        try {
            return read.get();
        } catch (IllegalArgumentException e) {
            throw new DecodeError(expected, diag(value));
        }
    }

    /** An other entry's key read by {@code read}, or null when it isn't of that
     *  type: the entry goes to another member (dgtlrift/cddlc#136). */
    public static <T> T tryKey(java.util.function.Supplier<T> read) {
        try {
            return read.get();
        } catch (IllegalArgumentException e) {
            return null;
        }
    }

    /** An entry no member takes, at its key. */
    public static DecodeError noOtherMembers(Object key, Object value, String expected) {
        DecodeError e = new DecodeError(expected, diag(value));
        e.path = "$" + seg(key);
        return e;
    }

    /** A JSON table key that is an integer in decimal, as one; else the text. */
    public static Object intKey(String k) {
        if (!k.matches("-?[0-9]+")) return k;
        try { return Long.parseLong(k); } catch (NumberFormatException e) { return new BigInteger(k); }
    }

    /** A map member's key as a step: {@code .name}, {@code ["a b"]}, or {@code [1]}. */
    public static String seg(Object key) {
        if (key instanceof String s) {
            if (s.matches("[A-Za-z_][A-Za-z0-9_-]*")) return "." + s;
            StringBuilder b = new StringBuilder("[\"");
            for (int i = 0; i < s.length(); i++) {
                char c = s.charAt(i);
                switch (c) {
                    case '"': b.append("\\\""); break;
                    case '\\': b.append("\\\\"); break;
                    case '\n': b.append("\\n"); break;
                    case '\r': b.append("\\r"); break;
                    case '\t': b.append("\\t"); break;
                    case '\b': b.append("\\b"); break;
                    case '\f': b.append("\\f"); break;
                    default:
                        if (c < 0x20) b.append(String.format("\\u%04x", (int) c));
                        else b.append(c);
                }
            }
            return b.append("\"]").toString();
        }
        return "[" + key + "]";
    }

    /** Whether a raw map key is one of a map's named members' keys, by type:
     *  text, or an integer (dgtlrift/cddlc#181). */
    public static boolean isNamedKey(Object k, List<String> texts, List<Long> ints) {
        if (k instanceof String s) return texts.contains(s);
        if (k instanceof Long l) return ints.contains(l);
        if (k instanceof BigInteger b) return b.bitLength() < 64 && ints.contains(b.longValue());
        return false;
    }

    /** A map has only its named members: the first other key is an error there. */
    public static void onlyNamed(Object raw, String type, List<String> texts, List<Long> ints) {
        if (!(raw instanceof Map<?, ?> in)) return;
        for (Map.Entry<?, ?> e : in.entrySet()) {
            if (!isNamedKey(e.getKey(), texts, ints)) {
                DecodeError d = new DecodeError("no other members (" + type + ")", diag(e.getValue()));
                d.path = "$" + seg(e.getKey());
                throw d;
            }
        }
    }

    /** An item in short diagnostic notation, as every language's report writes it:
     *  {@code 1}, {@code "x"}, {@code h'0102'}, {@code array(2)}, {@code 1("x")}. */
    public static String diag(Object v) {
        if (v == null) return "null";
        if (v instanceof Boolean b) return b.toString();
        if (v instanceof Long || v instanceof BigInteger || v instanceof Integer) return v.toString();
        if (v instanceof Double d) return floatText(d);
        if (v instanceof Float f) return floatText(f);
        if (v instanceof String s) {
            int n = s.codePointCount(0, s.length());
            String q = n > 32 ? s.substring(0, s.offsetByCodePoints(0, 32)) : s;
            return "\"" + q.replace("\\", "\\\\").replace("\"", "\\\"") + (n > 32 ? "..." : "") + "\"";
        }
        if (v instanceof byte[] b) {
            StringBuilder h = new StringBuilder("h'");
            for (int i = 0; i < Math.min(b.length, 16); i++) h.append(String.format("%02x", b[i] & 0xff));
            return h.append(b.length > 16 ? "...'" : "'").toString();
        }
        if (v instanceof List<?> l) return "array(" + l.size() + ")";
        if (v instanceof Map<?, ?> m) return "map(" + m.size() + ")";
        if (v instanceof Tagged t) return Long.toUnsignedString(t.tag()) + "(" + diag(t.value()) + ")";
        return String.valueOf(v);
    }

    /** A float as Python writes it ({@code 1.5}, {@code 0.0}, {@code 1e+16}), so every
     *  language's report agrees. */
    public static String floatText(double f) {
        if (Double.isNaN(f)) return "nan";
        if (Double.isInfinite(f)) return f > 0 ? "inf" : "-inf";
        if (f == 0) return 1 / f < 0 ? "-0.0" : "0.0";
        java.math.BigDecimal b = new java.math.BigDecimal(Double.toString(Math.abs(f))).stripTrailingZeros();
        String digits = b.unscaledValue().toString();
        int exp = digits.length() - 1 - b.scale();
        String sign = f < 0 ? "-" : "";
        if (exp >= -4 && exp < 16) {
            String plain = b.toPlainString();
            return sign + (plain.contains(".") ? plain : plain + ".0");
        }
        String mant = digits.length() == 1 ? digits : digits.charAt(0) + "." + digits.substring(1);
        return sign + mant + "e" + (exp < 0 ? "-" : "+") + String.format("%02d", Math.abs(exp));
    }

    /** A choice's value in the value model, keeping a float's width and a byte string's encoding. */
    public static Object choiceToRaw(Object v) {
        if (v instanceof Float f) return f32(f);
        if (v instanceof byte[] b) return bytes(b);
        return v;
    }

    public static IllegalArgumentException invalid(String at, String message) {
        return new IllegalArgumentException(at + ": " + message);
    }

    public static IllegalArgumentException mismatch(String at, String want, Object v) {
        return new DecodeError(want, diag(v));
    }

    static String kindName(Object v) {
        if (v == null) return "null";
        if (v instanceof Boolean) return "a bool";
        if (isNint(v)) return "a negative integer";
        if (v instanceof Long || v instanceof BigInteger) return "an unsigned integer";
        if (v instanceof Double) return "a float";
        if (v instanceof String) return "text";
        if (v instanceof byte[]) return "a byte string";
        if (v instanceof Map) return "a map";
        if (v instanceof List) return "an array";
        if (v instanceof Tagged) return "a tag";
        return "an unknown value";
    }

    public static boolean isUint(Object v) {
        return (v instanceof Long l && l >= 0) || (v instanceof BigInteger b && b.signum() >= 0);
    }

    public static boolean isNint(Object v) {
        return (v instanceof Long l && l < 0) || (v instanceof BigInteger b && b.signum() < 0);
    }

    public static boolean isFloat(Object v) { return v instanceof Double; }

    public static boolean isText(Object v) { return v instanceof String; }

    public static boolean isBool(Object v) { return v instanceof Boolean; }

    public static long asUint(Object v, String at) {
        if (v instanceof Long l && l >= 0) return l;
        if (v instanceof BigInteger b && b.signum() >= 0 && b.compareTo(TWO_64) < 0) return b.longValue();
        throw mismatch(at, "an unsigned integer", v);
    }

    public static long asInt(Object v, String at) {
        if (v instanceof Long l) return l;
        throw mismatch(at, "an integer", v);
    }

    public static double asFloat64(Object v, String at) {
        if (v instanceof Double d) return d;
        if (v instanceof Long l) return l;
        if (v instanceof BigInteger b) return b.doubleValue();
        throw mismatch(at, "a number", v);
    }

    public static float asFloat32(Object v, String at) { return (float) asFloat64(v, at); }

    public static boolean asBool(Object v, String at) {
        if (v instanceof Boolean b) return b;
        throw mismatch(at, "a bool", v);
    }

    public static String asText(Object v, String at) {
        if (v instanceof String s) return s;
        throw mismatch(at, "text", v);
    }

    public static Null asNull(Object v, String at) {
        if (v != null) throw mismatch(at, "null", v);
        return Null.NULL;
    }

    @SuppressWarnings("unchecked")
    public static Map<String, Object> asMap(Object v, String at) {
        if (!(v instanceof Map<?, ?> in)) throw mismatch(at, "a map", v);
        // Keys are read as text: an integer key (a Long from toRaw, or text
        // from the parser) as its decimal text (dgtlrift/cddlc#176).
        Map<String, Object> out = new LinkedHashMap<>();
        for (Map.Entry<?, ?> e : in.entrySet()) out.put(String.valueOf(e.getKey()), e.getValue());
        return out;
    }

    @SuppressWarnings("unchecked")
    public static List<Object> asList(Object v, String at) {
        if (v instanceof List) return (List<Object>) v;
        throw mismatch(at, "an array", v);
    }

    /** A required member's raw value. */
    public static Object required(Map<String, Object> m, String key, String at) {
        if (!m.containsKey(key)) throw new DecodeError("member '" + key + "' (" + at + ")", diag(m));
        return m.get(key);
    }

    /** A required member's raw value, from a map's named members ({@link #namedMembers}):
     *  missing, the error's item is the whole map. */
    public static Object required(Map<String, Object> m, String key, String at, Object whole) {
        if (!m.containsKey(key)) throw new DecodeError("member '" + key + "' (" + at + ")", diag(whole));
        return m.get(key);
    }

    /** Whether an optional member is present (null counts as absent). */
    public static boolean present(Map<String, Object> m, String key) { return m.get(key) != null; }

    public static IllegalArgumentException noVariant(String at, Object v) {
        return new DecodeError("one of " + at + "'s alternatives", diag(v));
    }

    /** CDDL {@code .size} on text counts UTF-8 bytes. */
    public static int utf8Length(String s) { return s.getBytes(StandardCharsets.UTF_8).length; }

    // ── Equality for generated types holding byte strings ──────────────────────

    public static boolean eq(Object a, Object b) {
        if (a instanceof List<?> x && b instanceof List<?> y) {
            if (x.size() != y.size()) return false;
            for (int i = 0; i < x.size(); i++) {
                if (!eq(x.get(i), y.get(i))) return false;
            }
            return true;
        }
        return Arrays.deepEquals(new Object[] {a}, new Object[] {b});
    }

    public static int hash(Object a) {
        if (a instanceof List<?> x) {
            int h = 1;
            for (Object o : x) h = 31 * h + hash(o);
            return h;
        }
        return Arrays.deepHashCode(new Object[] {a});
    }
"#;

/// CBOR via Jackson's CBOR streaming API: tags kept raw, maps and arrays
/// written with a definite length.
pub const CBOR_JACKSON: &str = r#"
    // ── CBOR (Jackson) ─────────────────────────────────────────────────────────

    public static Object bytes(byte[] v) { return v; }

    public static byte[] asBytes(Object v, String at) {
        if (v instanceof byte[] b) return b;
        throw mismatch(at, "a byte string", v);
    }

    public static Object tag(long tag, Object v) { return new Tagged(tag, v); }

    /** A decoded map as it was read: its keys with their types. */
    public static Map<?, ?> asRawMap(Object v, String at) {
        if (v instanceof Map<?, ?> in) return in;
        throw mismatch(at, "a map", v);
    }

    /** A map's named members, keyed by their keys' text: only the entries whose
     *  keys are named members' keys by type, so `"1"` isn't the member `1`. */
    public static Map<String, Object> namedMembers(Object v, String at, List<String> texts, List<Long> ints) {
        Map<String, Object> out = new LinkedHashMap<>();
        for (Map.Entry<?, ?> e : asRawMap(v, at).entrySet()) {
            if (isNamedKey(e.getKey(), texts, ints)) out.put(String.valueOf(e.getKey()), e.getValue());
        }
        return out;
    }

    public static Object untag(Object v, long tag, String at) {
        if (v instanceof Tagged t && t.tag() == tag) return t.value();
        // Jackson reads a bignum (tag 2 or 3 around its magnitude bytes) as a
        // number, dropping the tag: give back the magnitude (RFC 8949 §3.4.3).
        if ((tag == 2 || tag == 3) && v instanceof java.math.BigInteger b) {
            java.math.BigInteger m = tag == 2 ? b : b.negate().subtract(java.math.BigInteger.ONE);
            if (m.signum() >= 0) {
                byte[] raw = m.toByteArray();
                int skip = raw.length > 1 && raw[0] == 0 ? 1 : 0;
                return java.util.Arrays.copyOfRange(raw, m.signum() == 0 ? raw.length : skip, raw.length);
            }
        }
        throw new DecodeError("tag " + tag, diag(v));
    }

    /**
     * A raw value as CBOR. Written here rather than by Jackson's generator, which
     * writes an integer past a long as a bignum (tag 2 or 3), where CBOR has an
     * integer item for it up to 2^64 - 1 and down to -2^64, and takes a tag
     * number as an int.
     */
    /** Whether maps are written in dCBOR's key order ({@code --dcbor}). */
    private static final boolean DCBOR = @@DCBOR@@;

    public static byte[] encode(Object raw) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        write(out, raw);
        return out.toByteArray();
    }

    /** An item's head: its major type and argument, unsigned (a long's 64-bit pattern). */
    private static void head(ByteArrayOutputStream out, int major, long n) {
        int m = major << 5;
        if (Long.compareUnsigned(n, 24) < 0) {
            out.write(m | (int) n);
        } else if (Long.compareUnsigned(n, 0x100) < 0) {
            out.write(m | 24);
            out.write((int) n);
        } else if (Long.compareUnsigned(n, 0x10000) < 0) {
            out.write(m | 25);
            be(out, n, 2);
        } else if (Long.compareUnsigned(n, 0x100000000L) < 0) {
            out.write(m | 26);
            be(out, n, 4);
        } else {
            out.write(m | 27);
            be(out, n, 8);
        }
    }

    /** The low `bytes` bytes of `n`, big-endian. */
    private static void be(ByteArrayOutputStream out, long n, int bytes) {
        for (int i = bytes - 1; i >= 0; i--) {
            out.write((int) (n >>> (8 * i)));
        }
    }

    private static void write(ByteArrayOutputStream out, Object v) {
        if (v == null) {
            out.write(0xf6);
        } else if (v instanceof Boolean b) {
            out.write(b ? 0xf5 : 0xf4);
        } else if (v instanceof Long l) {
            if (l >= 0) head(out, 0, l);
            else head(out, 1, -1 - l);
        } else if (v instanceof BigInteger b) {
            if (b.signum() >= 0 && b.compareTo(TWO_64) < 0) {
                head(out, 0, b.longValue());
            } else if (b.signum() < 0 && b.negate().compareTo(TWO_64) <= 0) {
                head(out, 1, b.negate().subtract(BigInteger.ONE).longValue());
            } else {
                // Past 64 bits: a bignum (RFC 8949 §3.4.3).
                BigInteger m = b.signum() >= 0 ? b : b.negate().subtract(BigInteger.ONE);
                byte[] mag = m.toByteArray();
                int skip = mag.length > 1 && mag[0] == 0 ? 1 : 0;
                head(out, 6, b.signum() >= 0 ? 2 : 3);
                head(out, 2, mag.length - skip);
                out.write(mag, skip, mag.length - skip);
            }
        } else if (v instanceof F16 f) {
            out.write(0xf9);
            be(out, halfBits(f.value()), 2);
        } else if (v instanceof F32 f) {
            out.write(0xfa);
            be(out, Float.floatToRawIntBits(f.value()) & 0xffffffffL, 4);
        } else if (v instanceof Double d) {
            out.write(0xfb);
            be(out, Double.doubleToRawLongBits(d), 8);
        } else if (v instanceof String s) {
            byte[] utf8 = s.getBytes(StandardCharsets.UTF_8);
            head(out, 3, utf8.length);
            out.write(utf8, 0, utf8.length);
        } else if (v instanceof byte[] b) {
            head(out, 2, b.length);
            out.write(b, 0, b.length);
        } else if (v instanceof Tagged t) {
            head(out, 6, t.tag());
            write(out, t.value());
        } else if (v instanceof Map<?, ?> m && DCBOR) {
            // dCBOR: the entries in the order of their encoded keys
            // (dgtlrift/cddlc#506).
            head(out, 5, m.size());
            List<byte[][]> es = new java.util.ArrayList<>();
            for (Map.Entry<?, ?> e : m.entrySet()) {
                es.add(new byte[][] {encode(e.getKey()), encode(e.getValue())});
            }
            es.sort((x, y) -> java.util.Arrays.compareUnsigned(x[0], y[0]));
            for (byte[][] e : es) {
                out.write(e[0], 0, e[0].length);
                out.write(e[1], 0, e[1].length);
            }
        } else if (v instanceof Map<?, ?> m) {
            head(out, 5, m.size());
            for (Map.Entry<?, ?> e : m.entrySet()) {
                // An integer key (a Long) is written as an integer (dgtlrift/cddlc#176).
                write(out, e.getKey());
                write(out, e.getValue());
            }
        } else if (v instanceof List<?> l) {
            head(out, 4, l.size());
            for (Object o : l) write(out, o);
        } else {
            throw new IllegalArgumentException("cannot encode " + v.getClass().getName());
        }
    }

    /**
     * Decodes one CBOR item, all of {@code data}. Read here rather than by
     * Jackson's parser, which reads every map key as text, so an integer key
     * {@code 1} and a text key {@code "1"} were one (dgtlrift/cddlc#181): a map
     * keeps its keys' types (a Long or BigInteger, or a String).
     */
    public static Object decode(byte[] data) {
        if (data.length == 0) throw new IllegalArgumentException("invalid CBOR: empty input");
        Reader r = new Reader(data);
        Object v = r.item(0);
        if (r.pos != data.length) throw new IllegalArgumentException("invalid CBOR: trailing data after the value");
        return v;
    }

    /**
     * Decodes {@code data} as a type with {@code read} (its {@code fromRaw}): a
     * failure is a {@link DecodeError} with the byte offset of the item at its
     * path (dgtlrift/cddlc#164).
     */
    public static <T> T decodeAs(byte[] data, java.util.function.Function<Object, T> read) {
        Object raw;
        try {
            raw = decode(data);
        } catch (DecodeError e) {
            throw e;
        } catch (IllegalArgumentException e) {
            throw new DecodeError("well-formed CBOR", e.getMessage());
        }
        try {
            return read.apply(raw);
        } catch (DecodeError e) {
            e.offset = offsetAt(data, e.path);
            throw e;
        }
    }

    /** The byte offset of the item a path names ({@code $.a[1]["b c"]}), its tags
     *  included: in a map, {@code .name} and {@code ["x"]} are text keys and
     *  {@code [1]} an integer key; in an array, {@code [1]} is an index. */
    static Integer offsetAt(byte[] data, String path) {
        Reader r = new Reader(data);
        int i = 1;
        try {
            while (i < path.length()) {
                int at = r.pos;
                while ((data[r.pos] & 0xff) >> 5 == 6) r.arg(r.u8() & 0x1f);
                int b = data[r.pos] & 0xff;
                Object want;
                if (path.charAt(i) == '.') {
                    int j = i + 1;
                    while (j < path.length() && path.charAt(j) != '.' && path.charAt(j) != '[') j++;
                    want = path.substring(i + 1, j);
                    i = j;
                } else if (path.startsWith("[\"", i)) {
                    int j = i + 2;
                    StringBuilder t = new StringBuilder();
                    while (path.charAt(j) != '"') {
                        char c = path.charAt(j);
                        if (c == '\\') {
                            char e = path.charAt(++j);
                            switch (e) {
                                case 'n': t.append('\n'); break;
                                case 'r': t.append('\r'); break;
                                case 't': t.append('\t'); break;
                                case 'b': t.append('\b'); break;
                                case 'f': t.append('\f'); break;
                                case 'u': t.append((char) Integer.parseInt(path.substring(j + 1, j + 5), 16)); j += 4; break;
                                default: t.append(e);
                            }
                        } else {
                            t.append(c);
                        }
                        j++;
                    }
                    want = t.toString();
                    i = j + 2;
                } else if (path.charAt(i) == '[') {
                    int j = path.indexOf(']', i);
                    want = Long.parseLong(path.substring(i + 1, j));
                    i = j + 1;
                } else {
                    return null;
                }
                int major = b >> 5;
                r.u8();
                long n = r.arg(b & 0x1f);
                boolean open = r.indefinite();
                if (major == 4 && want instanceof Long k) {
                    if (!open && k >= n) return null;
                    for (long e = 0; e < k; e++) {
                        if (open && (data[r.pos] & 0xff) == 0xff) return null;
                        r.value(0);
                    }
                    if (open && (data[r.pos] & 0xff) == 0xff) return null;
                } else if (major == 5) {
                    boolean hit = false;
                    for (long e = 0; open ? (data[r.pos] & 0xff) != 0xff : e < n; e++) {
                        Object key = r.value(0);
                        boolean same = want instanceof String w ? w.equals(key)
                            : (key instanceof Long || key instanceof BigInteger) && new BigInteger(key.toString()).equals(BigInteger.valueOf((Long) want));
                        if (same) { hit = true; break; }
                        r.value(0);
                    }
                    if (!hit) return null;
                } else {
                    return null;
                }
                if (i >= path.length()) return r.pos;
            }
            return 0;
        } catch (RuntimeException e) {
            return null;
        }
    }

    /** Reads well-formed CBOR (RFC 8949) from one buffer. */
    static final class Reader {
        private static final Object BREAK = new Object();
        final byte[] d;
        int pos;
        private boolean indefinite;

        Reader(byte[] d) { this.d = d; }

        boolean indefinite() { return indefinite; }

        static IllegalArgumentException bad(String why) {
            return new IllegalArgumentException("invalid CBOR: " + why);
        }

        int u8() {
            if (pos >= d.length) throw bad("unexpected end of input");
            return d[pos++] & 0xff;
        }

        /** A head's argument, as a long's 64 bits; sets {@code indefinite} for 31. */
        long arg(int ai) {
            indefinite = false;
            if (ai < 24) return ai;
            int n;
            switch (ai) {
                case 24: n = 1; break;
                case 25: n = 2; break;
                case 26: n = 4; break;
                case 27: n = 8; break;
                case 31: indefinite = true; return 0;
                default: throw bad("reserved additional information " + ai);
            }
            long v = 0;
            for (int i = 0; i < n; i++) v = (v << 8) | u8();
            return v;
        }

        /** A length that fits what's left of the input (each item is a byte at least). */
        int length(long n) {
            if (n < 0 || n > d.length - pos) throw bad("length " + Long.toUnsignedString(n) + " past the end of the input");
            return (int) n;
        }

        byte[] chunk(int major) {
            int n = length(arg(u8() & 0x1f));
            byte[] out = Arrays.copyOfRange(d, pos, pos + n);
            pos += n;
            return out;
        }

        byte[] string(int major, int ai) {
            long n = arg(ai);
            if (!indefinite) {
                int len = length(n);
                byte[] out = Arrays.copyOfRange(d, pos, pos + len);
                pos += len;
                return out;
            }
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            while (true) {
                if (pos >= d.length) throw bad("unexpected end of input");
                int b = d[pos] & 0xff;
                if (b == 0xff) { pos++; return out.toByteArray(); }
                if (b >> 5 != major || (b & 0x1f) == 31) throw bad("a chunk of another type in an indefinite-length string");
                out.writeBytes(chunk(major));
            }
        }

        Object item(int depth) {
            if (depth > 1000) throw bad("nested too deeply");
            int b = u8();
            int major = b >> 5, ai = b & 0x1f;
            switch (major) {
                case 0: {
                    long v = arg(ai);
                    if (indefinite) throw bad("an indefinite-length integer");
                    return v >= 0 ? (Object) v : new BigInteger(Long.toUnsignedString(v));
                }
                case 1: {
                    long n = arg(ai);
                    if (indefinite) throw bad("an indefinite-length integer");
                    return n >= 0 ? (Object) (-1 - n) : BigInteger.ONE.negate().subtract(new BigInteger(Long.toUnsignedString(n)));
                }
                case 2:
                    return string(2, ai);
                case 3: {
                    byte[] raw = string(3, ai);
                    try {
                        return java.nio.charset.StandardCharsets.UTF_8.newDecoder()
                            .onMalformedInput(java.nio.charset.CodingErrorAction.REPORT)
                            .onUnmappableCharacter(java.nio.charset.CodingErrorAction.REPORT)
                            .decode(java.nio.ByteBuffer.wrap(raw)).toString();
                    } catch (java.nio.charset.CharacterCodingException e) {
                        throw bad("text that isn't UTF-8");
                    }
                }
                case 4: {
                    long n = arg(ai);
                    List<Object> l = new ArrayList<>();
                    if (indefinite) {
                        for (Object x; (x = item(depth + 1)) != BREAK; ) l.add(x);
                    } else {
                        int len = length(n);
                        for (int i = 0; i < len; i++) l.add(value(depth + 1));
                    }
                    return l;
                }
                case 5: {
                    long n = arg(ai);
                    Map<Object, Object> m = new LinkedHashMap<>();
                    boolean open = indefinite;
                    int len = open ? Integer.MAX_VALUE : length(n);
                    for (int i = 0; i < len; i++) {
                        Object k = open ? item(depth + 1) : value(depth + 1);
                        if (k == BREAK) break;
                        if (m.containsKey(k)) throw bad("duplicate map key " + k);
                        m.put(k, value(depth + 1));
                    }
                    return m;
                }
                case 6: {
                    long tag = arg(ai);
                    if (indefinite) throw bad("an indefinite-length tag");
                    return new Tagged(tag, value(depth + 1));
                }
                default:
                    switch (ai) {
                        case 20: return Boolean.FALSE;
                        case 21: return Boolean.TRUE;
                        case 22: case 23: return null;
                        case 25: {
                            int h = (u8() << 8) | u8();
                            int exp = (h >> 10) & 0x1f, mant = h & 0x3ff;
                            double v = exp == 0 ? mant * Math.pow(2, -24)
                                : exp == 31 ? (mant == 0 ? Double.POSITIVE_INFINITY : Double.NaN)
                                : (1 + mant / 1024.0) * Math.pow(2, exp - 15);
                            return (h & 0x8000) != 0 ? -v : v;
                        }
                        case 26: return (double) Float.intBitsToFloat((int) arg(26));
                        case 27: return Double.longBitsToDouble(arg(27));
                        case 31: return BREAK;
                        default: throw bad("unsupported simple value " + ai);
                    }
            }
        }

        /** An item where a break can't be. */
        Object value(int depth) {
            Object v = item(depth);
            if (v == BREAK) throw bad("a break outside an indefinite-length item");
            return v;
        }
    }
}
"#;

pub const CBOR_JACKSON_IMPORTS: &[&str] = &[
    "java.io.ByteArrayOutputStream",
    "java.io.IOException",
    "java.io.UncheckedIOException",
];

/// JSON: byte strings are base64url text without padding, and JSON has no tags.
const JSON_BYTES_AND_TAGS: &str = r#"
    public static Object bytes(byte[] v) { return Base64.getUrlEncoder().withoutPadding().encodeToString(v); }

    public static byte[] asBytes(Object v, String at) {
        if (v instanceof String s) {
            try {
                return Base64.getUrlDecoder().decode(s.replace("=", ""));
            } catch (IllegalArgumentException e) {
                throw invalid(at, "invalid base64url: " + e.getMessage());
            }
        }
        throw mismatch(at, "base64url text", v);
    }

    /** JSON has no tags: the value is written as is. */
    public static Object tag(long tag, Object v) { return v; }

    /** JSON has no tags: the value is read as is. */
    public static Object untag(Object v, long tag, String at) { return v; }

    /** A decoded object as it was read, its entries in order. */
    public static Map<?, ?> asRawMap(Object v, String at) {
        if (v instanceof Map<?, ?> in) return in;
        throw mismatch(at, "a map", v);
    }

    /** An object's named members: the entries whose keys are named members'
     *  keys, all text in JSON (dgtlrift/cddlc#136). */
    public static Map<String, Object> namedMembers(Object v, String at, List<String> texts, List<Long> ints) {
        Map<String, Object> out = new LinkedHashMap<>();
        for (Map.Entry<?, ?> e : asRawMap(v, at).entrySet()) {
            if (isNamedKey(e.getKey(), texts, ints)) out.put(String.valueOf(e.getKey()), e.getValue());
        }
        return out;
    }
"#;

/// JSON via Jackson's streaming API (Java SE).
pub fn json_jackson() -> String {
    format!("\n    // ── JSON (Jackson) ─────────────────────────────────────────────────────────\n\n    private static final JsonFactory FACTORY = JsonFactory.builder()\n        .enable(StreamReadFeature.STRICT_DUPLICATE_DETECTION)\n        .build();\n{JSON_BYTES_AND_TAGS}{JSON_JACKSON_CODEC}")
}

const JSON_JACKSON_CODEC: &str = r#"
    public static byte[] encode(Object raw) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        try (JsonGenerator g = FACTORY.createGenerator(out)) {
            write(g, raw);
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
        return out.toByteArray();
    }

    private static void write(JsonGenerator g, Object v) throws IOException {
        if (v == null) {
            g.writeNull();
        } else if (v instanceof Boolean b) {
            g.writeBoolean(b);
        } else if (v instanceof Long l) {
            g.writeNumber(l.longValue());
        } else if (v instanceof BigInteger b) {
            g.writeNumber(b);
        } else if (v instanceof F16 f) {
            g.writeNumber(f.value());
        } else if (v instanceof F32 f) {
            g.writeNumber(f.value());
        } else if (v instanceof Double d) {
            g.writeNumber(d.doubleValue());
        } else if (v instanceof String s) {
            g.writeString(s);
        } else if (v instanceof Map<?, ?> m) {
            g.writeStartObject(m, m.size());
            for (Map.Entry<?, ?> e : m.entrySet()) {
                g.writeFieldName((String) e.getKey());
                write(g, e.getValue());
            }
            g.writeEndObject();
        } else if (v instanceof List<?> l) {
            g.writeStartArray(l, l.size());
            for (Object o : l) write(g, o);
            g.writeEndArray();
        } else {
            throw new IllegalArgumentException("cannot encode " + v.getClass().getName());
        }
    }


    /** Decodes {@code data} as a type with {@code read} (its {@code fromRaw}): a
     *  failure is a {@link DecodeError} at its path (dgtlrift/cddlc#164). */
    public static <T> T decodeAs(byte[] data, java.util.function.Function<Object, T> read) {
        Object raw;
        try {
            raw = decode(data);
        } catch (DecodeError e) {
            throw e;
        } catch (IllegalArgumentException e) {
            throw new DecodeError("well-formed JSON", e.getMessage());
        }
        return read.apply(raw);
    }

    public static Object decode(byte[] data) {
        try (JsonParser p = FACTORY.createParser(data)) {
            if (p.nextToken() == null) throw new IllegalArgumentException("empty input");
            Object v = read(p);
            if (p.nextToken() != null) throw new IllegalArgumentException("trailing data after the value");
            return v;
        } catch (IOException e) {
            throw new IllegalArgumentException("invalid JSON: " + e.getMessage(), e);
        }
    }

    private static Object read(JsonParser p) throws IOException {
        JsonToken t = p.currentToken();
        switch (t) {
            case START_OBJECT: {
                Map<String, Object> m = new LinkedHashMap<>();
                while (p.nextToken() == JsonToken.FIELD_NAME) {
                    String k = p.currentName();
                    p.nextToken();
                    m.put(k, read(p));
                }
                return m;
            }
            case START_ARRAY: {
                List<Object> l = new ArrayList<>();
                while (p.nextToken() != JsonToken.END_ARRAY) l.add(read(p));
                return l;
            }
            case VALUE_STRING:
                return p.getText();
            case VALUE_NUMBER_INT:
                return p.getNumberType() == JsonParser.NumberType.BIG_INTEGER ? p.getBigIntegerValue() : (Object) p.getLongValue();
            case VALUE_NUMBER_FLOAT:
                return p.getDoubleValue();
            case VALUE_TRUE:
                return Boolean.TRUE;
            case VALUE_FALSE:
                return Boolean.FALSE;
            case VALUE_NULL:
                return null;
            default:
                throw new IllegalArgumentException("unexpected JSON token " + t);
        }
    }
}
"#;

pub const JSON_JACKSON_IMPORTS: &[&str] = &[
    "com.fasterxml.jackson.core.JsonFactory",
    "com.fasterxml.jackson.core.JsonGenerator",
    "com.fasterxml.jackson.core.JsonParser",
    "com.fasterxml.jackson.core.JsonToken",
    "com.fasterxml.jackson.core.StreamReadFeature",
    "java.io.ByteArrayOutputStream",
    "java.io.IOException",
    "java.io.UncheckedIOException",
    "java.util.Base64",
];

/// JSON via Jakarta JSON-P (Jakarta EE). `toJson` / `fromJson` also back the
/// generated JSON-B serializers.
pub fn json_jsonp() -> String {
    format!("\n    // ── JSON (Jakarta JSON-P) ──────────────────────────────────────────────────\n{JSON_BYTES_AND_TAGS}{JSON_JSONP_CODEC}")
}

const JSON_JSONP_CODEC: &str = r#"
    public static byte[] encode(Object raw) {
        StringWriter out = new StringWriter();
        try (JsonWriter w = Json.createWriter(out)) {
            w.write(toJson(raw));
        }
        return out.toString().getBytes(StandardCharsets.UTF_8);
    }


    /** Decodes {@code data} as a type with {@code read} (its {@code fromRaw}): a
     *  failure is a {@link DecodeError} at its path (dgtlrift/cddlc#164). */
    public static <T> T decodeAs(byte[] data, java.util.function.Function<Object, T> read) {
        Object raw;
        try {
            raw = decode(data);
        } catch (DecodeError e) {
            throw e;
        } catch (IllegalArgumentException e) {
            throw new DecodeError("well-formed JSON", e.getMessage());
        }
        return read.apply(raw);
    }

    public static Object decode(byte[] data) {
        // A Reader, not a stream: stream encoding detection needs four bytes ("0" has one).
        try (JsonReader r = Json.createReader(new StringReader(new String(data, StandardCharsets.UTF_8)))) {
            return fromJson(r.readValue());
        } catch (JsonException e) {
            throw new IllegalArgumentException("invalid JSON: " + e.getMessage(), e);
        }
    }

    /** A raw value as a JSON-P value. */
    public static JsonValue toJson(Object v) {
        if (v == null) return JsonValue.NULL;
        if (v instanceof Boolean b) return b ? JsonValue.TRUE : JsonValue.FALSE;
        if (v instanceof Long l) return Json.createValue(l.longValue());
        if (v instanceof BigInteger b) return Json.createValue(b);
        // The shortest decimal that reads back as the same float32.
        if (v instanceof F32 f) return Json.createValue(new BigDecimal(Float.toString(f.value())));
        if (v instanceof F16 f) return Json.createValue(new BigDecimal(Float.toString(f.value())));
        if (v instanceof Double d) return Json.createValue(d.doubleValue());
        if (v instanceof String s) return Json.createValue(s);
        if (v instanceof Map<?, ?> m) {
            JsonObjectBuilder b = Json.createObjectBuilder();
            for (Map.Entry<?, ?> e : m.entrySet()) b.add((String) e.getKey(), toJson(e.getValue()));
            return b.build();
        }
        if (v instanceof List<?> l) {
            JsonArrayBuilder b = Json.createArrayBuilder();
            for (Object o : l) b.add(toJson(o));
            return b.build();
        }
        throw new IllegalArgumentException("cannot encode " + v.getClass().getName());
    }

    /** A JSON-P value as a raw value. */
    public static Object fromJson(JsonValue v) {
        switch (v.getValueType()) {
            case OBJECT: {
                Map<String, Object> m = new LinkedHashMap<>();
                for (Map.Entry<String, JsonValue> e : v.asJsonObject().entrySet()) m.put(e.getKey(), fromJson(e.getValue()));
                return m;
            }
            case ARRAY: {
                List<Object> l = new ArrayList<>();
                for (JsonValue o : v.asJsonArray()) l.add(fromJson(o));
                return l;
            }
            case STRING:
                return ((JsonString) v).getString();
            case NUMBER: {
                JsonNumber n = (JsonNumber) v;
                if (n.isIntegral()) {
                    BigInteger b = n.bigIntegerValueExact();
                    return b.bitLength() < 64 ? (Object) b.longValue() : b;
                }
                return n.doubleValue();
            }
            case TRUE:
                return Boolean.TRUE;
            case FALSE:
                return Boolean.FALSE;
            default:
                return null;
        }
    }
}
"#;

pub const JSON_JSONP_IMPORTS: &[&str] = &[
    "jakarta.json.Json",
    "jakarta.json.JsonArrayBuilder",
    "jakarta.json.JsonException",
    "jakarta.json.JsonNumber",
    "jakarta.json.JsonObjectBuilder",
    "jakarta.json.JsonReader",
    "jakarta.json.JsonString",
    "jakarta.json.JsonValue",
    "jakarta.json.JsonWriter",
    "java.io.StringReader",
    "java.io.StringWriter",
    "java.math.BigDecimal",
    "java.util.Base64",
];

pub const COMMON_IMPORTS: &[&str] = &[
    "java.math.BigInteger",
    "java.nio.charset.StandardCharsets",
    "java.util.ArrayList",
    "java.util.Arrays",
    "java.util.LinkedHashMap",
    "java.util.List",
    "java.util.Map",
];
