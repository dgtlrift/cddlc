//! The runtime emitted into every generated PHP package, under the package's
//! `Runtime` namespace: the item model (`Item`), CDDL null (`Nil`), the error
//! (`CddlException`), and `R`, the checks and a self-contained CBOR or JSON
//! codec. PHP 8.1+, 64-bit. `__NS__` is replaced by the package's namespace.

/// `Item`: a CBOR or JSON data item, so text and bytes (both PHP strings) and
/// integers and floats stay apart.
pub const ITEM: &str = r#"<?php

declare(strict_types=1);

namespace __NS__\Runtime;

/**
 * A CBOR or JSON data item. Its kind `k` is uint, nint, float, bool, null,
 * text, bytes, array, map or tag; its value `v` is an int, a float, a bool, a
 * string, a list of items (an array), a list of [key, value] item pairs (a
 * map) or the tagged item. A uint above PHP_INT_MAX is held as its 64-bit
 * pattern, a negative int.
 */
final class Item
{
    public function __construct(
        public string $k,
        public mixed $v = null,
        /** A float's width: 16, 32 or 64. */
        public int $w = 64,
        /** A float16's bits as read, so it's written back as it was. */
        public ?int $bits = null,
        /** A tag's number. */
        public int $n = 0,
        /** A null that was CBOR `undefined`, written back as itself. */
        public bool $undefined = false,
    ) {
    }
}
"#;

/// `Nil`: CDDL's null. PHP's own `null` means a member is absent.
pub const NIL: &str = r#"<?php

declare(strict_types=1);

namespace __NS__\Runtime;

/**
 * CDDL's `null` / `nil`: CBOR or JSON null. PHP's own `null` means a member
 * is absent, so a null that's there is `Nil::Null`.
 */
enum Nil
{
    case Null;
}
"#;

/// `CddlException`: a value that doesn't fit its type, or input that doesn't
/// decode.
pub const EXCEPTION: &str = r#"<?php

declare(strict_types=1);

namespace __NS__\Runtime;

/**
 * A value that doesn't fit its CDDL type, or input that doesn't decode. The
 * message starts with where: the type and member (`Reading.value: ...`).
 *
 * A decode error also says where and why (dgtlrift/cddlc#164): the path from
 * the root (`$.steps[1].id`), the item's byte offset in the input, the item
 * found there in diagnostic notation, and what was expected. For a choice,
 * `attempts` says why each alternative didn't decode.
 */
final class CddlException extends \RuntimeException
{
    /** Where it failed, from the root: `.name` or `["a b"]` for a key, `[1]` for an index. */
    public string $path = '$';

    /** The byte offset of the item at `path` in the input, when known. */
    public ?int $offset = null;

    /** That item, in diagnostic notation: `"x"`, `array(2)`, `h'0102'`. */
    public ?string $found = null;

    /** What was expected there: `an unsigned integer`, `member 'id' (Reading)`. */
    public ?string $expected = null;

    /** The item was the right type, but broke a control (`.le`, `.size`, ...). */
    public bool $constraint = false;

    /** @var list<string> For a choice: why each alternative didn't decode. */
    public array $attempts = [];
}
"#;

/// The start of `R`, shared by both formats: making items, reading them back
/// with their kind checked, and checking PHP values before encoding.
pub const R_COMMON: &str = r#"<?php

declare(strict_types=1);

namespace __NS__\Runtime;

/**
 * The runtime: items to and from PHP values, each checked, and the codec.
 *
 * @internal used by the generated types
 */
final class R
{
    private const KINDS = [
        'uint' => 'an unsigned integer', 'nint' => 'a negative integer', 'float' => 'a float',
        'bool' => 'a bool', 'null' => 'null', 'text' => 'text', 'bytes' => 'a byte string',
        'array' => 'an array', 'map' => 'a map', 'tag' => 'a tag',
    ];

    public static function fail(string $at, string $msg): never
    {
        throw new CddlException($at . ': ' . $msg);
    }

    /**
     * A decode error at the item `$item`: what was expected there, and what
     * was found.
     */
    public static function bad(string $at, string $msg, Item $item, string $expected): never
    {
        $e = new CddlException($at . ': ' . $msg);
        $e->expected = $expected;
        $e->found = self::diag($item);
        $e->offset = self::offsetOf($item);
        throw $e;
    }

    /** A value that breaks a control: `$step` is the member's step from its type. */
    public static function violated(string $at, string $msg, string $step = ''): never
    {
        $e = new CddlException($at . ': ' . $msg);
        $e->constraint = true;
        $e->expected = $msg;
        $e->path = '$' . $step;
        throw $e;
    }

    /** None of a choice's alternatives takes the item. */
    public static function noVariant(string $at, string $expected, Item $item, array $attempts = []): never
    {
        $e = new CddlException($at . ': no variant matches ' . self::kindName($item));
        $e->expected = $expected;
        $e->found = self::diag($item);
        $e->offset = self::offsetOf($item);
        $e->attempts = $attempts;
        throw $e;
    }

    /** Input that isn't well-formed CBOR or JSON. */
    public static function malformed(string $msg, int $pos): never
    {
        $e = new CddlException($msg);
        $e->expected = 'well-formed ' . (str_starts_with($msg, 'json') ? 'JSON' : 'CBOR');
        $e->offset = $pos;
        throw $e;
    }

    /**
     * Runs `$f`, a step down from where the decoder is: an error it throws
     * gets the step in its path.
     *
     * @template T
     * @param callable(): T $f
     * @return T
     */
    /**
     * A repeated group's members, read as one record (dgtlrift/cddlc#318): an
     * error at its member `[m]` is at `[$base + m]`, the member's index in the
     * array; any other at the group's first member, `[$base]`.
     */
    public static function inGroup(int $base, callable $f): mixed
    {
        try {
            return $f();
        } catch (CddlException $e) {
            $rest = substr($e->path, 1);
            if (preg_match('/^\[([0-9]+)\]/', $rest, $m)) {
                $e->path = '$[' . ($base + (int) $m[1]) . ']' . substr($rest, strlen($m[0]));
            } else {
                $e->path = '$[' . $base . ']' . $rest;
            }
            throw $e;
        }
    }

    public static function step(string $step, callable $f): mixed
    {
        try {
            return $f();
        } catch (CddlException $e) {
            $e->path = '$' . $step . substr($e->path, 1);
            throw $e;
        }
    }

    /**
     * Reads each item with `$f`, each a step `[i]` down (`[$first + i]`).
     *
     * @template T
     * @param list<Item> $items
     * @param callable(Item): T $f
     * @return list<T>
     */
    public static function each(array $items, callable $f, int $first = 0): array
    {
        $out = [];
        foreach ($items as $i => $x) {
            $out[] = self::step('[' . ($first + $i) . ']', static fn () => $f($x));
        }
        return $out;
    }

    /**
     * Which items of a record each member takes, when the array's length
     * doesn't say (dgtlrift/cddlc#134): in order, greedily, with backtracking,
     * as CDDL matches a group. `$bounds`: each member's [fewest, most] (most
     * null: no most). `$fit($m, $i)`: whether item `$i` is a value of member
     * `$m`. Returns [counts, 0], or [null, the furthest item no member takes]
     * (`$n` when there are too few).
     *
     * @param list<array{int, ?int}> $bounds
     * @param callable(int, int): bool $fit
     * @return array{?list<int>, int}
     */
    public static function match(array $bounds, int $n, callable $fit): array
    {
        $members = count($bounds);
        $need = array_fill(0, $members + 1, 0);
        for ($m = $members - 1; $m >= 0; $m--) {
            $need[$m] = $need[$m + 1] + $bounds[$m][0];
        }
        if ($n < $need[0]) {
            return [null, $n];
        }
        $memo = [];
        $counts = array_fill(0, $members, 0);
        $stuck = 0;
        $fits = static function (int $m, int $i) use (&$memo, $fit, $n): bool {
            $key = $m * ($n + 1) + $i;
            if (!array_key_exists($key, $memo)) {
                $memo[$key] = (bool) $fit($m, $i);
            }
            return $memo[$key];
        };
        $go = static function (int $m, int $i) use (&$go, &$counts, &$stuck, $fits, $bounds, $need, $members, $n): bool {
            if ($m === $members) {
                if ($i === $n) {
                    return true;
                }
                $stuck = max($stuck, $i);
                return false;
            }
            $cap = $n - $i - $need[$m + 1];
            if ($bounds[$m][1] !== null) {
                $cap = min($cap, $bounds[$m][1]);
            }
            $run = 0;
            while ($run < $cap && $fits($m, $i + $run)) {
                $run++;
            }
            if ($run < $bounds[$m][0]) {
                $stuck = max($stuck, $i + $run);
                return false;
            }
            for ($k = $run; $k >= $bounds[$m][0]; $k--) {
                $counts[$m] = $k;
                if ($go($m + 1, $i + $k)) {
                    return true;
                }
            }
            return false;
        };
        return $go(0, 0) ? [$counts, 0] : [null, $stuck];
    }

    /** A map key's step: `.name`, `["a b"]`, or `[1]` for an integer key. */
    public static function keyStep(Item $key): string
    {
        return match ($key->k) {
            'text' => self::textStep($key->v),
            'uint' => '[' . sprintf('%u', $key->v) . ']',
            'nint' => '[' . $key->v . ']',
            default => '[' . self::diag($key) . ']',
        };
    }

    /** A text key's step: `.name`, or `["a b"]` when it isn't an identifier. */
    public static function textStep(string $k): string
    {
        if (preg_match('/\A[A-Za-z_][A-Za-z0-9_-]*\z/', $k) === 1) {
            return '.' . $k;
        }
        // A JSON string: `"`, `\` and control characters escaped (dgtlrift/cddlc#164).
        return '[' . json_encode($k, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES) . ']';
    }

    private static ?\WeakMap $offsets = null;

    /** Records the byte offset an item was read at. */
    public static function at(Item $item, int $pos): Item
    {
        self::$offsets ??= new \WeakMap();
        self::$offsets[$item] = $pos;
        return $item;
    }

    /** The byte offset an item was read at, if it was read. */
    public static function offsetOf(Item $item): ?int
    {
        // A tag's content is at its tag: the item the path names (dgtlrift/cddlc#318).
        while (self::$tagOf !== null && isset(self::$tagOf[$item])) {
            $item = self::$tagOf[$item];
        }
        return self::$offsets !== null && isset(self::$offsets[$item]) ? self::$offsets[$item] : null;
    }

    /**
     * The order a map's other entries were decoded in, when it has several
     * members with computed keys (dgtlrift/cddlc#136): [member, index] for
     * each. Beside the value, not in it, so comparing values leaves it out.
     */
    private static ?\WeakMap $wireOrder = null;

    /**
     * Records the order a value's other entries were decoded in.
     *
     * @template T of object
     * @param T $v
     * @param list<array{0: string, 1: int}> $order
     * @return T
     */
    public static function withWireOrder(object $v, array $order): object
    {
        self::$wireOrder ??= new \WeakMap();
        self::$wireOrder[$v] = $order;
        return $v;
    }

    /**
     * The order a value's other entries were decoded in; none if it wasn't decoded.
     *
     * @return list<array{0: string, 1: int}>
     */
    public static function wireOrder(object $v): array
    {
        return self::$wireOrder !== null && isset(self::$wireOrder[$v]) ? self::$wireOrder[$v] : [];
    }

    /** The tag each decoded tag's content came out of. */
    private static ?\WeakMap $tagOf = null;

    /** An item in short diagnostic notation: `1`, `"x"`, `h'0102'`, `array(2)`. */
    public static function diag(Item $item): string
    {
        switch ($item->k) {
            case 'uint':
                return sprintf('%u', $item->v);
            case 'nint':
                return (string) $item->v;
            case 'float':
                $x = $item->v;
                if (is_nan($x)) {
                    return 'NaN';
                }
                if (is_infinite($x)) {
                    return $x > 0 ? 'Infinity' : '-Infinity';
                }
                $t = var_export($x, true);
                return str_contains($t, '.') || str_contains($t, 'E') ? $t : $t . '.0';
            case 'bool':
                return $item->v ? 'true' : 'false';
            case 'null':
                return $item->undefined ? 'undefined' : 'null';
            case 'text':
                $t = substr($item->v, 0, 32);
                return '"' . addcslashes($t, '"\\') . (strlen($item->v) > 32 ? '..."' : '"');
            case 'bytes':
                return "h'" . bin2hex(substr($item->v, 0, 16)) . (strlen($item->v) > 16 ? "...'" : "'");
            case 'array':
                return 'array(' . count($item->v) . ')';
            case 'map':
                return 'map(' . count($item->v) . ')';
            case 'tag':
                return sprintf('%u', $item->n) . '(' . self::diag($item->v) . ')';
        }
        return $item->k;
    }

    // ── PHP values to items ───────────────────────────────────────────────────

    public static function uint(int $n): Item
    {
        return new Item('uint', $n);
    }

    public static function int(int $n): Item
    {
        return new Item($n < 0 ? 'nint' : 'uint', $n);
    }

    /** A float16: the nearest one, rounding half to even. */
    public static function f16(float $x, string $at): Item
    {
        $bits = self::halfBits($x);
        if ($bits === null) {
            self::fail($at, 'too large for a float16');
        }
        return new Item('float', self::half($bits), 16, $bits);
    }

    public static function f32(float $x): Item
    {
        return new Item('float', $x, 32);
    }

    public static function f64(float $x): Item
    {
        return new Item('float', $x, 64);
    }

    public static function bool(bool $b): Item
    {
        return new Item('bool', $b);
    }

    public static function null(): Item
    {
        return new Item('null');
    }

    public static function text(string $s): Item
    {
        return new Item('text', $s);
    }

    /** @param list<Item> $items */
    public static function array(array $items): Item
    {
        return new Item('array', $items);
    }

    /** @param list<array{0: Item, 1: Item}> $pairs */
    public static function map(array $pairs): Item
    {
        return new Item('map', $pairs);
    }

    /** CDDL null, from `Nil::Null`. */
    public static function nil(mixed $x, string $at): Item
    {
        self::wantNil($x, $at);
        return self::null();
    }

    /**
     * Sorts a map's entries by their keys' encodings, for deterministic
     * (dCBOR) output.
     *
     * @param list<array{0: Item, 1: Item}> $pairs
     * @return list<array{0: Item, 1: Item}>
     */
    public static function sortPairs(array $pairs): array
    {
        usort($pairs, static fn (array $a, array $b): int => strcmp(self::keyBytes($a[0]), self::keyBytes($b[0])));
        return $pairs;
    }

    /**
     * The item with every map's entries in key order, to compare two items
     * whose maps may list the same members in another order.
     */
    public static function canonical(Item $item): Item
    {
        return match ($item->k) {
            'array' => new Item('array', array_map(self::canonical(...), $item->v)),
            'map' => new Item('map', self::sortPairs(array_map(
                static fn (array $p): array => [self::canonical($p[0]), self::canonical($p[1])],
                $item->v,
            ))),
            'tag' => new Item('tag', self::canonical($item->v), 64, null, $item->n),
            default => $item,
        };
    }

    public static function kindName(Item $item): string
    {
        return self::KINDS[$item->k] ?? 'an unknown value';
    }

    public static function mismatch(string $at, string $want, Item $item): never
    {
        self::bad($at, 'expected ' . $want . ', got ' . self::kindName($item), $item, $want);
    }

    // ── Items to PHP values, each kind checked ────────────────────────────────

    public static function asUint(Item $item, string $at): int
    {
        if ($item->k !== 'uint') {
            self::mismatch($at, 'an unsigned integer', $item);
        }
        return $item->v;
    }

    public static function asInt(Item $item, string $at): int
    {
        if ($item->k === 'nint' || ($item->k === 'uint' && $item->v >= 0)) {
            return $item->v;
        }
        if ($item->k === 'uint') {
            self::bad($at, 'integer out of range', $item, 'an integer');
        }
        self::mismatch($at, 'an integer', $item);
    }

    public static function asFloat(Item $item, string $at): float
    {
        if ($item->k === 'float') {
            return $item->v;
        }
        if ($item->k === 'nint') {
            return (float) $item->v;
        }
        if ($item->k === 'uint') {
            // Above 2^63, the 64-bit pattern: read it unsigned.
            return $item->v < 0 ? (float) $item->v + 18446744073709551616.0 : (float) $item->v;
        }
        self::mismatch($at, 'a number', $item);
    }

    public static function asBool(Item $item, string $at): bool
    {
        if ($item->k !== 'bool') {
            self::mismatch($at, 'a bool', $item);
        }
        return $item->v;
    }

    public static function asText(Item $item, string $at): string
    {
        if ($item->k !== 'text') {
            self::mismatch($at, 'text', $item);
        }
        return $item->v;
    }

    public static function asNull(Item $item, string $at): Nil
    {
        if ($item->k !== 'null') {
            self::mismatch($at, 'null', $item);
        }
        return Nil::Null;
    }

    /**
     * A value of a type or null: `Nil::Null` for null, else what `$f` reads.
     *
     * @template T
     * @param callable(Item): T $f
     * @return T|Nil
     */
    public static function orNull(Item $item, callable $f): mixed
    {
        return $item->k === 'null' ? Nil::Null : $f($item);
    }

    /** An integer key: an integer item, or its decimal text (as JSON writes it). */
    public static function asIntKey(Item $item, string $at): int
    {
        if ($item->k === 'text' && preg_match('/\A-?(?:0|[1-9][0-9]{0,18})\z/', $item->v) === 1) {
            $n = (int) $item->v;
            if ((string) $n === $item->v) {
                return $n;
            }
        }
        if ($item->k === 'uint' || $item->k === 'nint') {
            return $item->v;
        }
        self::mismatch($at, 'an integer key', $item);
    }

    /** A map key, with an integer key JSON wrote as text read back as the integer. */
    public static function keyItem(Item $item): Item
    {
        if ($item->k === 'text' && preg_match('/\A-?(?:0|[1-9][0-9]{0,18})\z/', $item->v) === 1) {
            $n = (int) $item->v;
            if ((string) $n === $item->v) {
                return self::int($n);
            }
        }
        return $item;
    }

    /** @return list<Item> */
    public static function asArray(Item $item, string $at): array
    {
        if ($item->k !== 'array') {
            self::mismatch($at, 'an array', $item);
        }
        return $item->v;
    }

    /**
     * A map item as an array from key to item. A key is text, or an integer
     * key as its decimal text (as PHP turns it into an int key).
     *
     * @return array<string|int, Item>
     */
    public static function asMap(Item $item, string $at): array
    {
        if ($item->k !== 'map') {
            self::mismatch($at, 'a map', $item);
        }
        $m = [];
        foreach ($item->v as [$key, $val]) {
            if ($key->k === 'text') {
                $kv = $key->v;
            } elseif ($key->k === 'uint') {
                $kv = sprintf('%u', $key->v);
            } elseif ($key->k === 'nint') {
                $kv = (string) $key->v;
            } else {
                self::bad($at, 'map keys must be text or integers', $key, 'a text or integer key');
            }
            if (array_key_exists($kv, $m)) {
                self::step(self::keyStep($key), static fn () => self::bad($at, 'duplicate key "' . $kv . '"', $key, 'a key not already in the map'));
            }
            $m[$kv] = $val;
        }
        return $m;
    }

    /**
     * Whether a key item is one of a map's named members' keys, by type: text
     * in `$texts`, or an integer whose decimal text is in `$ints`
     * (dgtlrift/cddlc#181).
     *
     * @param list<string> $texts
     * @param list<string> $ints
     */
    public static function isNamedKey(Item $key, array $texts, array $ints): bool
    {
        return match ($key->k) {
            'text' => in_array($key->v, $texts, true),
            'uint' => in_array(sprintf('%u', $key->v), $ints, true),
            'nint' => in_array((string) $key->v, $ints, true),
            default => false,
        };
    }

    /**
     * A map's named members, keyed as asMap keys them: only the entries whose
     * keys are named members' keys by type, so a text `"1"` among the other
     * entries isn't the member `1` (dgtlrift/cddlc#181).
     *
     * @param list<string> $texts
     * @param list<string> $ints
     * @return array<string, Item>
     */
    public static function namedMembers(Item $item, string $at, array $texts, array $ints): array
    {
        $m = [];
        foreach (self::asPairs($item, $at) as [$key, $val]) {
            if (self::isNamedKey($key, $texts, $ints)) {
                $m[$key->k === 'uint' ? sprintf('%u', $key->v) : (string) $key->v] = $val;
            }
        }
        return $m;
    }

    /**
     * The key `$f` reads, as `[$key]`, or null when it isn't one of `$f`'s
     * type: a trial of one member with computed keys (dgtlrift/cddlc#136).
     */
    public static function tryKey(callable $f): ?array
    {
        try {
            return [$f()];
        } catch (CddlException $e) {
            return null;
        }
    }

    /**
     * An other entry's key, read by `$f`: one of another type is a member the
     * map doesn't have, as in a struct (dgtlrift/cddlc#318).
     */
    public static function otherKey(callable $f, Item $value, string $expected): mixed
    {
        try {
            return $f();
        } catch (CddlException $e) {
            self::bad('', $expected, $value, $expected);
        }
    }

    /**
     * A map item's entries, keys and values as items.
     *
     * @return list<array{0: Item, 1: Item}>
     */
    public static function asPairs(Item $item, string $at): array
    {
        if ($item->k !== 'map') {
            self::mismatch($at, 'a map', $item);
        }
        return $item->v;
    }

    /**
     * Fails on the first member the map lacks, at the map (`$map`).
     *
     * @param array<string|int, Item> $m
     * @param list<string> $keys
     */
    public static function requireAll(array $m, array $keys, string $at, Item $map): void
    {
        foreach ($keys as $key) {
            if (!array_key_exists($key, $m)) {
                $e = new CddlException($at . ': missing member "' . $key . '"');
                $e->expected = "member '" . $key . "' (" . $at . ')';
                $e->found = self::diag($map);
                $e->offset = self::offsetOf($map);
                throw $e;
            }
        }
    }

    /**
     * Runs `$f`, which checks a value decoded from `$raw`: a control it breaks
     * gets the item it was read from, at its path (dgtlrift/cddlc#164).
     *
     * @template T
     * @param callable(): T $f
     * @return T
     */
    public static function validating(Item $raw, callable $f): mixed
    {
        try {
            return $f();
        } catch (CddlException $e) {
            if ($e->constraint && $e->found === null) {
                $item = self::itemAt($raw, $e->path);
                if ($item !== null) {
                    $e->found = self::diag($item);
                    $e->offset = self::offsetOf($item);
                }
            }
            throw $e;
        }
    }

    /** The item at a path (`$.a[1]`) below `$item`, through tags. */
    private static function itemAt(Item $item, string $path): ?Item
    {
        preg_match_all('/\.([A-Za-z_][A-Za-z0-9_-]*)|\["((?:[^"\\\\]|\\\\.)*)"\]|\[(-?[0-9]+)\]/', substr($path, 1), $steps, PREG_SET_ORDER);
        foreach ($steps as $step) {
            while ($item->k === 'tag') {
                $item = $item->v;
            }
            if (isset($step[3]) && $step[3] !== '') {
                $i = (int) $step[3];
                if ($item->k === 'array') {
                    $item = $item->v[$i] ?? null;
                } elseif ($item->k === 'map') {
                    $item = self::entry($item, static fn (Item $k) => ($k->k === 'uint' || $k->k === 'nint') && $k->v === $i);
                } else {
                    return null;
                }
            } else {
                $key = $step[1] !== '' ? $step[1] : json_decode('"' . $step[2] . '"');
                $item = $item->k === 'map' ? self::entry($item, static fn (Item $k) => $k->k === 'text' && $k->v === $key) : null;
            }
            if ($item === null) {
                return null;
            }
        }
        while ($item->k === 'tag') {
            $item = $item->v;
        }
        return $item;
    }

    /** A map item's value for the first key `$is` takes. */
    private static function entry(Item $map, callable $is): ?Item
    {
        foreach ($map->v as [$k, $v]) {
            if ($is($k)) {
                return $v;
            }
        }
        return null;
    }

    /** @param array<string|int, Item> $m */
    public static function required(array $m, string $key, string $at): Item
    {
        if (!array_key_exists($key, $m)) {
            $e = new CddlException($at . ': missing member "' . $key . '"');
            $e->expected = "member '" . $key . "' (" . $at . ')';
            throw $e;
        }
        return $m[$key];
    }

    /**
     * Whether an optional member is there: a null counts as absent, unless
     * the member's type is null.
     *
     * @param array<string|int, Item> $m
     */
    public static function present(array $m, string $key, bool $nullable = false): bool
    {
        return array_key_exists($key, $m) && ($nullable || $m[$key]->k !== 'null');
    }

    /**
     * Fails on a key the map's type doesn't name.
     *
     * @param array<string|int, Item> $m
     * @param list<string> $named
     */
    public static function onlyNamed(array $m, array $named, string $at): void
    {
        foreach ($m as $k => $item) {
            if (!in_array((string) $k, $named, true)) {
                $e = new CddlException($at . ': unknown member ' . $k);
                $e->expected = 'no other members (' . $at . ')';
                $e->found = self::diag($item);
                $e->offset = self::offsetOf($item);
                $e->path = '$' . self::textStep((string) $k);
                throw $e;
            }
        }
    }

    // ── Checks on PHP values before encoding ──────────────────────────────────

    private static function phpKind(mixed $x): string
    {
        return is_object($x) ? $x::class : get_debug_type($x);
    }

    public static function wantInt(mixed $x, string $at): int
    {
        if (!is_int($x)) {
            self::fail($at, 'expected an int, got ' . self::phpKind($x));
        }
        return $x;
    }

    public static function wantFloat(mixed $x, string $at): float
    {
        if (!is_float($x) && !is_int($x)) {
            self::fail($at, 'expected a float, got ' . self::phpKind($x));
        }
        return (float) $x;
    }

    public static function wantBool(mixed $x, string $at): bool
    {
        if (!is_bool($x)) {
            self::fail($at, 'expected a bool, got ' . self::phpKind($x));
        }
        return $x;
    }

    public static function wantText(mixed $x, string $at): string
    {
        if (!is_string($x)) {
            self::fail($at, 'expected a string, got ' . self::phpKind($x));
        }
        if (!mb_check_encoding($x, 'UTF-8')) {
            self::fail($at, 'text is not valid UTF-8');
        }
        return $x;
    }

    public static function wantBytes(mixed $x, string $at): string
    {
        if (!is_string($x)) {
            self::fail($at, 'expected a string of bytes, got ' . self::phpKind($x));
        }
        return $x;
    }

    public static function wantItem(mixed $x, string $at): Item
    {
        if (!$x instanceof Item) {
            self::fail($at, 'expected an Item, got ' . self::phpKind($x));
        }
        return $x;
    }

    public static function wantNil(mixed $x, string $at): Nil
    {
        if ($x !== Nil::Null) {
            self::fail($at, 'expected Nil::Null, got ' . self::phpKind($x));
        }
        return $x;
    }

    /** @return list<mixed> */
    public static function wantList(mixed $x, string $at): array
    {
        if (!is_array($x) || !array_is_list($x)) {
            self::fail($at, 'expected a list, got ' . self::phpKind($x));
        }
        return $x;
    }

    /** @return array<mixed> */
    public static function wantArray(mixed $x, string $at): array
    {
        if (!is_array($x)) {
            self::fail($at, 'expected an array, got ' . self::phpKind($x));
        }
        return $x;
    }

    /**
     * An instance of the class `$class`.
     *
     * @template T of object
     * @param class-string<T> $class
     * @return T
     */
    public static function wantObject(mixed $x, string $class, string $at): object
    {
        if (!$x instanceof $class) {
            self::fail($at, 'expected ' . $class . ', got ' . self::phpKind($x));
        }
        return $x;
    }

    /** $a <= $b, unsigned (a uint above PHP_INT_MAX is negative). */
    public static function ule(int $a, int $b): bool
    {
        return ($a ^ PHP_INT_MIN) <= ($b ^ PHP_INT_MIN);
    }

    /** $a < $b, unsigned. */
    public static function ult(int $a, int $b): bool
    {
        return ($a ^ PHP_INT_MIN) < ($b ^ PHP_INT_MIN);
    }

    /** Whether no bit outside `$mask` is set in the bytes `$s`. */
    public static function bitsIn(string $s, string $mask): bool
    {
        for ($i = 0, $n = strlen($s); $i < $n; $i++) {
            $m = $i < strlen($mask) ? ord($mask[$i]) : 0;
            if ((ord($s[$i]) & ~$m) !== 0) {
                return false;
            }
        }
        return true;
    }

    // ── Any value (an inline choice of types) ─────────────────────────────────

    public static function fromPhp(mixed $x, string $at): Item
    {
        return match (true) {
            $x instanceof Item => $x,
            is_int($x) => self::int($x),
            is_float($x) => self::f64($x),
            is_string($x) => self::text($x),
            is_bool($x) => self::bool($x),
            $x === Nil::Null => self::null(),
            default => self::fail($at, 'cannot encode ' . self::phpKind($x)),
        };
    }

    /** The first of `$alts` (each from an item to a value) that reads `$item`: a choice of named types. */
    public static function firstOf(Item $item, array $alts): mixed
    {
        $err = null;
        foreach ($alts as $f) {
            try {
                return $f($item);
            } catch (CddlException $e) {
                $err = $e;
            }
        }
        throw $err;
    }

    public static function toPhp(Item $item): mixed
    {
        // A uint above PHP_INT_MAX stays an Item: as an int it would be negative.
        if ($item->k === 'uint' && $item->v < 0) {
            return $item;
        }
        return match ($item->k) {
            'uint', 'nint', 'float', 'bool', 'text' => $item->v,
            'null' => Nil::Null,
            default => $item,
        };
    }

    // ── float16 ───────────────────────────────────────────────────────────────

    /** A float16's value. */
    public static function half(int $h): float
    {
        $e = ($h >> 10) & 0x1f;
        $m = $h & 0x3ff;
        if ($e === 0) {
            $v = $m * 2.0 ** -24;
        } elseif ($e === 31) {
            $v = $m === 0 ? INF : NAN;
        } else {
            $v = ($m + 1024) * 2.0 ** ($e - 25);
        }
        return ($h & 0x8000) !== 0 ? -$v : $v;
    }

    /** The bits of the float16 nearest `$x`, or null when it's too large for one. */
    public static function halfBits(float $x): ?int
    {
        if (is_nan($x)) {
            return 0x7e00;
        }
        $sign = ($x < 0 || ($x == 0.0 && fdiv(1.0, $x) < 0)) ? 0x8000 : 0;
        $a = abs($x);
        if (is_infinite($a)) {
            return $sign | 0x7c00;
        }
        // Below 2^-14, a subnormal: a multiple of 2^-24.
        $m = round($a * 16777216.0, 0, PHP_ROUND_HALF_EVEN);
        if ($m < 1024.0) {
            return $sign | (int) $m;
        }
        $e = 0;
        $f = $a;
        while ($f >= 2.0) {
            $f /= 2.0;
            $e++;
        }
        while ($f < 1.0) {
            $f *= 2.0;
            $e--;
        }
        $mant = round(($f - 1.0) * 1024.0, 0, PHP_ROUND_HALF_EVEN);
        if ($mant >= 1024.0) {
            $mant = 0.0;
            $e++;
        }
        if ($e > 15) {
            return null;
        }
        return $sign | (($e + 15) << 10) | (int) $mant;
    }
"#;

/// The CBOR half of `R` (RFC 8949): definite lengths, maps in the order
/// given, each float at its width, tags kept.
pub const R_CBOR: &str = r#"
    // ── CBOR codec ────────────────────────────────────────────────────────────

    public static function bytes(string $s): Item
    {
        return new Item('bytes', $s);
    }

    public static function asBytes(Item $item, string $at): string
    {
        if ($item->k !== 'bytes') {
            self::mismatch($at, 'a byte string', $item);
        }
        return $item->v;
    }

    public static function tag(int $n, Item $item): Item
    {
        return new Item('tag', $item, 64, null, $n);
    }

    public static function untag(Item $item, int $n, string $at): Item
    {
        if ($item->k !== 'tag' || $item->n !== $n) {
            self::bad($at, 'expected CBOR tag ' . sprintf('%u', $n), $item, 'tag ' . sprintf('%u', $n));
        }
        if ($item->v instanceof Item) {
            self::$tagOf ??= new \WeakMap();
            self::$tagOf[$item->v] = $item;
        }
        return $item->v;
    }

    /** An item head: its major type and (unsigned) argument. */
    private static function head(int $major, int $n): string
    {
        $m = $major << 5;
        if ($n >= 0 && $n < 24) {
            return chr($m | $n);
        }
        if ($n >= 0 && $n < 0x100) {
            return chr($m | 24) . chr($n);
        }
        if ($n >= 0 && $n < 0x10000) {
            return chr($m | 25) . pack('n', $n);
        }
        if ($n >= 0 && $n < 0x100000000) {
            return chr($m | 26) . pack('N', $n);
        }
        return chr($m | 27) . pack('J', $n);
    }

    private static function enc(Item $item, string &$out): void
    {
        switch ($item->k) {
            case 'uint':
                $out .= self::head(0, $item->v);
                break;
            case 'nint':
                $out .= self::head(1, -1 - $item->v);
                break;
            case 'float':
                if ($item->w === 16) {
                    $out .= "\xf9" . pack('n', $item->bits ?? self::halfBits($item->v) ?? 0x7c00);
                } elseif ($item->w === 32) {
                    $out .= "\xfa" . pack('G', $item->v);
                } else {
                    $out .= "\xfb" . pack('E', $item->v);
                }
                break;
            case 'bool':
                $out .= $item->v ? "\xf5" : "\xf4";
                break;
            case 'null':
                $out .= $item->undefined ? "\xf7" : "\xf6";
                break;
            case 'text':
                $out .= self::head(3, strlen($item->v)) . $item->v;
                break;
            case 'bytes':
                $out .= self::head(2, strlen($item->v)) . $item->v;
                break;
            case 'array':
                $out .= self::head(4, count($item->v));
                foreach ($item->v as $x) {
                    self::enc($x, $out);
                }
                break;
            case 'map':
                $out .= self::head(5, count($item->v));
                foreach ($item->v as [$k, $v]) {
                    self::enc($k, $out);
                    self::enc($v, $out);
                }
                break;
            case 'tag':
                $out .= self::head(6, $item->n);
                self::enc($item->v, $out);
                break;
            default:
                throw new CddlException('cbor: cannot encode a ' . $item->k);
        }
    }

    /** An item as CBOR bytes. */
    public static function encode(Item $item): string
    {
        $out = '';
        self::enc($item, $out);
        return $out;
    }

    /** The CBOR encoding of a map key, for deterministic (dCBOR) order. */
    public static function keyBytes(Item $key): string
    {
        return self::encode($key);
    }

    private static function need(string $s, int $pos, int $n): void
    {
        if ($n < 0 || $pos + $n > strlen($s)) {
            self::malformed('cbor: unexpected end of input', $pos);
        }
    }

    private static function readArg(string $s, int &$pos, int $ai): int
    {
        if ($ai < 24) {
            return $ai;
        }
        switch ($ai) {
            case 24:
                self::need($s, $pos, 1);
                return ord($s[$pos++]);
            case 25:
                self::need($s, $pos, 2);
                $n = unpack('n', $s, $pos)[1];
                $pos += 2;
                return $n;
            case 26:
                self::need($s, $pos, 4);
                $n = unpack('N', $s, $pos)[1];
                $pos += 4;
                return $n;
            case 27:
                self::need($s, $pos, 8);
                $n = unpack('J', $s, $pos)[1];
                $pos += 8;
                return $n;
        }
        self::malformed('cbor: invalid additional information ' . $ai, $pos);
    }

    /** A byte or text string, definite or in chunks. */
    private static function readString(string $s, int &$pos, int $major, int $ai): string
    {
        if ($ai === 31) {
            $out = '';
            while (true) {
                self::need($s, $pos, 1);
                $ib = ord($s[$pos++]);
                if ($ib === 0xff) {
                    return $out;
                }
                if ($ib >> 5 !== $major) {
                    self::malformed('cbor: invalid chunk in an indefinite-length string', $pos);
                }
                $out .= self::readString($s, $pos, $major, $ib & 31);
            }
        }
        $n = self::readArg($s, $pos, $ai);
        if ($n < 0) {
            self::malformed('cbor: string too long', $pos);
        }
        self::need($s, $pos, $n);
        $str = substr($s, $pos, $n);
        $pos += $n;
        return $str;
    }

    /** An item, with the offset it was read at. */
    private static function dec(string $s, int &$pos, int $depth): Item
    {
        $start = $pos;
        return self::at(self::read($s, $pos, $depth), $start);
    }

    private static function read(string $s, int &$pos, int $depth): Item
    {
        if ($depth > 64) {
            self::malformed('cbor: nesting too deep', $pos);
        }
        self::need($s, $pos, 1);
        $ib = ord($s[$pos++]);
        $major = $ib >> 5;
        $ai = $ib & 31;
        switch ($major) {
            case 0:
                return new Item('uint', self::readArg($s, $pos, $ai));
            case 1:
                $n = self::readArg($s, $pos, $ai);
                if ($n < 0) {
                    self::malformed('cbor: negative integer out of range', $pos);
                }
                return new Item('nint', -1 - $n);
            case 2:
            case 3:
                $str = self::readString($s, $pos, $major, $ai);
                if ($major === 3) {
                    if (!mb_check_encoding($str, 'UTF-8')) {
                        self::malformed('cbor: text is not valid UTF-8', $pos);
                    }
                    return new Item('text', $str);
                }
                return new Item('bytes', $str);
            case 4:
            case 5:
                $n = $ai === 31 ? -1 : self::readArg($s, $pos, $ai);
                if ($ai !== 31 && $n < 0) {
                    self::malformed('cbor: too many items', $pos);
                }
                $items = [];
                for ($i = 0; $n < 0 || $i < $n; $i++) {
                    if ($n < 0) {
                        self::need($s, $pos, 1);
                        if (ord($s[$pos]) === 0xff) {
                            $pos++;
                            break;
                        }
                    }
                    if ($major === 4) {
                        $items[] = self::dec($s, $pos, $depth + 1);
                    } else {
                        $k = self::dec($s, $pos, $depth + 1);
                        $items[] = [$k, self::dec($s, $pos, $depth + 1)];
                    }
                }
                return new Item($major === 4 ? 'array' : 'map', $items);
            case 6:
                $n = self::readArg($s, $pos, $ai);
                return new Item('tag', self::dec($s, $pos, $depth + 1), 64, null, $n);
        }
        switch ($ai) {
            case 20:
                return new Item('bool', false);
            case 21:
                return new Item('bool', true);
            case 22:
                return new Item('null');
            case 23:
                return new Item('null', null, 64, null, 0, true);
            case 25:
                self::need($s, $pos, 2);
                $h = unpack('n', $s, $pos)[1];
                $pos += 2;
                return new Item('float', self::half($h), 16, $h);
            case 26:
                self::need($s, $pos, 4);
                $f = unpack('G', $s, $pos)[1];
                $pos += 4;
                return new Item('float', $f, 32);
            case 27:
                self::need($s, $pos, 8);
                $d = unpack('E', $s, $pos)[1];
                $pos += 8;
                return new Item('float', $d, 64);
        }
        self::malformed('cbor: unsupported simple value ' . $ai, $pos);
    }

    /** CBOR bytes as an item. */
    public static function decode(string $s): Item
    {
        $pos = 0;
        $item = self::dec($s, $pos, 0);
        if ($pos < strlen($s)) {
            self::malformed('cbor: trailing data after the value', $pos);
        }
        return $item;
    }
}
"#;

/// The JSON half of `R` (RFC 8259): byte strings are base64url text without
/// padding, and JSON has no tags.
pub const R_JSON: &str = r#"
    // ── JSON codec ────────────────────────────────────────────────────────────

    /** Bytes are base64url text in JSON. */
    public static function bytes(string $s): Item
    {
        return new Item('text', rtrim(strtr(base64_encode($s), '+/', '-_'), '='));
    }

    public static function asBytes(Item $item, string $at): string
    {
        if ($item->k !== 'text') {
            self::mismatch($at, 'base64url text', $item);
        }
        $t = $item->v;
        if (preg_match('/\A[A-Za-z0-9_-]*\z/', $t) !== 1 || strlen($t) % 4 === 1) {
            self::bad($at, 'invalid base64url', $item, 'base64url text');
        }
        $b = base64_decode(strtr($t, '-_', '+/') . str_repeat('=', (4 - strlen($t) % 4) % 4), true);
        if ($b === false) {
            self::bad($at, 'invalid base64url', $item, 'base64url text');
        }
        return $b;
    }

    /** JSON has no tags: the item is written as is. */
    public static function tag(int $n, Item $item): Item
    {
        return $item;
    }

    /** JSON has no tags: the item is read as is. */
    public static function untag(Item $item, int $n, string $at): Item
    {
        return $item;
    }

    private static function str(string $s): string
    {
        $out = '"';
        for ($i = 0, $n = strlen($s); $i < $n; $i++) {
            $c = $s[$i];
            $o = ord($c);
            $out .= match (true) {
                $c === '"' => '\\"',
                $c === '\\' => '\\\\',
                $c === "\n" => '\\n',
                $c === "\r" => '\\r',
                $c === "\t" => '\\t',
                $c === "\x08" => '\\b',
                $c === "\x0c" => '\\f',
                $o < 0x20 => sprintf('\\u%04x', $o),
                default => $c,
            };
        }
        return $out . '"';
    }

    /** The shortest decimal that reads back as the same float. */
    private static function num(float $x, int $w): string
    {
        if (is_nan($x) || is_infinite($x)) {
            throw new CddlException('json: cannot encode ' . $x);
        }
        // A float32 or float16 is written as its exact value, which any
        // reader takes as that float, whatever width it reads it at.
        if ($w === 32) {
            $x = unpack('G', pack('G', $x))[1];
        }
        for ($p = 1; $p <= 17; $p++) {
            $s = sprintf('%.' . $p . 'g', $x);
            if ((float) $s === $x) {
                break;
            }
        }
        if (strpbrk($s, '.eE') === false) {
            $s .= '.0';
        }
        return $s;
    }

    private static function enc(Item $item, string &$out): void
    {
        switch ($item->k) {
            case 'uint':
                $out .= sprintf('%u', $item->v);
                break;
            case 'nint':
                $out .= (string) $item->v;
                break;
            case 'float':
                $out .= self::num($item->v, $item->w);
                break;
            case 'bool':
                $out .= $item->v ? 'true' : 'false';
                break;
            case 'null':
                $out .= 'null';
                break;
            case 'text':
                $out .= self::str($item->v);
                break;
            case 'array':
                $out .= '[';
                foreach ($item->v as $i => $x) {
                    if ($i > 0) {
                        $out .= ',';
                    }
                    self::enc($x, $out);
                }
                $out .= ']';
                break;
            case 'map':
                $out .= '{';
                foreach ($item->v as $i => [$k, $v]) {
                    if ($i > 0) {
                        $out .= ',';
                    }
                    $out .= self::str($k->k === 'text' ? $k->v : sprintf($k->k === 'uint' ? '%u' : '%d', $k->v));
                    $out .= ':';
                    self::enc($v, $out);
                }
                $out .= '}';
                break;
            default:
                throw new CddlException('json: cannot encode a ' . $item->k);
        }
    }

    /** An item as JSON text. */
    public static function encode(Item $item): string
    {
        $out = '';
        self::enc($item, $out);
        return $out;
    }

    /** A map key's text, for deterministic order. */
    public static function keyBytes(Item $key): string
    {
        return self::encode($key);
    }

    private static function jerr(string $msg, int $pos): never
    {
        self::malformed('json: ' . $msg . ' at byte ' . ($pos + 1), $pos);
    }

    private static function ws(string $s, int $pos): int
    {
        return $pos + strspn($s, " \t\r\n", $pos);
    }

    private static function readString(string $s, int &$pos): string
    {
        $out = '';
        $pos++;
        $n = strlen($s);
        while (true) {
            if ($pos >= $n) {
                self::jerr('unterminated string', $pos);
            }
            $c = $s[$pos];
            if ($c === '"') {
                $pos++;
                return $out;
            }
            if (ord($c) < 0x20) {
                self::jerr('control character in string', $pos);
            }
            if ($c !== '\\') {
                $run = strcspn($s, "\"\\\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\x10\x11\x12\x13\x14\x15\x16\x17\x18\x19\x1a\x1b\x1c\x1d\x1e\x1f", $pos);
                $out .= substr($s, $pos, $run);
                $pos += $run;
                continue;
            }
            $e = $s[$pos + 1] ?? '';
            $simple = ['"' => '"', '\\' => '\\', '/' => '/', 'b' => "\x08", 'f' => "\x0c", 'n' => "\n", 'r' => "\r", 't' => "\t"];
            if (isset($simple[$e])) {
                $out .= $simple[$e];
                $pos += 2;
            } elseif ($e === 'u') {
                $hex = substr($s, $pos + 2, 4);
                if (strlen($hex) !== 4 || !ctype_xdigit($hex)) {
                    self::jerr('invalid \\u escape', $pos);
                }
                $cp = hexdec($hex);
                $pos += 6;
                if ($cp >= 0xd800 && $cp <= 0xdbff && substr($s, $pos, 2) === '\\u') {
                    $lo = substr($s, $pos + 2, 4);
                    if (strlen($lo) === 4 && ctype_xdigit($lo) && hexdec($lo) >= 0xdc00 && hexdec($lo) <= 0xdfff) {
                        $cp = 0x10000 + (($cp - 0xd800) << 10) + (hexdec($lo) - 0xdc00);
                        $pos += 6;
                    }
                }
                if ($cp >= 0xd800 && $cp <= 0xdfff) {
                    self::jerr('unpaired surrogate', $pos);
                }
                $out .= mb_chr($cp, 'UTF-8');
            } else {
                self::jerr('invalid escape', $pos);
            }
        }
    }

    private const U64MAX = '18446744073709551615';

    private static function readNumber(string $s, int &$pos): Item
    {
        if (preg_match('/\G-?(?:0|[1-9][0-9]*)/', $s, $m, 0, $pos) !== 1) {
            self::jerr('invalid value', $pos);
        }
        $int = $m[0];
        $p = $pos + strlen($int);
        $frac = preg_match('/\G\.[0-9]+/', $s, $m, 0, $p) === 1 ? $m[0] : '';
        $p += strlen($frac);
        $exp = preg_match('/\G[eE][-+]?[0-9]+/', $s, $m, 0, $p) === 1 ? $m[0] : '';
        $p += strlen($exp);
        $start = $pos;
        $pos = $p;
        if ($frac !== '' || $exp !== '') {
            return new Item('float', (float) ($int . $frac . $exp), 64);
        }
        $neg = $int[0] === '-';
        $digits = $neg ? substr($int, 1) : $int;
        $max = $neg ? '9223372036854775808' : self::U64MAX;
        if (strlen($digits) > strlen($max) || (strlen($digits) === strlen($max) && strcmp($digits, $max) > 0)) {
            self::jerr('integer out of range', $start);
        }
        if ($neg) {
            return self::int($digits === '9223372036854775808' ? PHP_INT_MIN : -(int) $digits);
        }
        if (strlen($digits) < 19 || (strlen($digits) === 19 && strcmp($digits, '9223372036854775807') <= 0)) {
            return new Item('uint', (int) $digits);
        }
        // Above PHP_INT_MAX: the 64-bit pattern, -(2^64 - n).
        $diff = self::subtract('18446744073709551616', $digits);
        return new Item('uint', $diff === '9223372036854775808' ? PHP_INT_MIN : -(int) $diff);
    }

    /** $a - $b for decimal strings, $a >= $b. */
    private static function subtract(string $a, string $b): string
    {
        $b = str_pad($b, strlen($a), '0', STR_PAD_LEFT);
        $out = '';
        $borrow = 0;
        for ($i = strlen($a) - 1; $i >= 0; $i--) {
            $d = ord($a[$i]) - ord($b[$i]) - $borrow;
            $borrow = $d < 0 ? 1 : 0;
            $out = chr(($d + 10 * $borrow) + 48) . $out;
        }
        return ltrim($out, '0') ?: '0';
    }

    /** A value, with the offset it starts at. */
    private static function dec(string $s, int &$pos, int $depth): Item
    {
        $pos = self::ws($s, $pos);
        $start = $pos;
        return self::at(self::read($s, $pos, $depth), $start);
    }

    private static function read(string $s, int &$pos, int $depth): Item
    {
        if ($depth > 64) {
            self::jerr('nesting too deep', $pos);
        }
        $c = $s[$pos] ?? '';
        if ($c === '{') {
            $pairs = [];
            $pos = self::ws($s, $pos + 1);
            if (($s[$pos] ?? '') === '}') {
                $pos++;
                return new Item('map', $pairs);
            }
            while (true) {
                $pos = self::ws($s, $pos);
                if (($s[$pos] ?? '') !== '"') {
                    self::jerr('expected a member name', $pos);
                }
                $key = self::readString($s, $pos);
                $pos = self::ws($s, $pos);
                if (($s[$pos] ?? '') !== ':') {
                    self::jerr("expected ':'", $pos);
                }
                $pos++;
                $pairs[] = [new Item('text', $key), self::dec($s, $pos, $depth + 1)];
                $pos = self::ws($s, $pos);
                $d = $s[$pos] ?? '';
                if ($d === '}') {
                    $pos++;
                    return new Item('map', $pairs);
                }
                if ($d !== ',') {
                    self::jerr("expected ',' or '}'", $pos);
                }
                $pos++;
            }
        }
        if ($c === '[') {
            $items = [];
            $pos = self::ws($s, $pos + 1);
            if (($s[$pos] ?? '') === ']') {
                $pos++;
                return new Item('array', $items);
            }
            while (true) {
                $items[] = self::dec($s, $pos, $depth + 1);
                $pos = self::ws($s, $pos);
                $d = $s[$pos] ?? '';
                if ($d === ']') {
                    $pos++;
                    return new Item('array', $items);
                }
                if ($d !== ',') {
                    self::jerr("expected ',' or ']'", $pos);
                }
                $pos++;
            }
        }
        if ($c === '"') {
            return new Item('text', self::readString($s, $pos));
        }
        foreach (['true' => true, 'false' => false] as $word => $b) {
            if (substr($s, $pos, strlen($word)) === $word) {
                $pos += strlen($word);
                return new Item('bool', $b);
            }
        }
        if (substr($s, $pos, 4) === 'null') {
            $pos += 4;
            return new Item('null');
        }
        return self::readNumber($s, $pos);
    }

    /** JSON text as an item. */
    public static function decode(string $s): Item
    {
        if (!mb_check_encoding($s, 'UTF-8')) {
            self::malformed('json: input is not valid UTF-8', 0);
        }
        $pos = 0;
        $item = self::dec($s, $pos, 0);
        if (self::ws($s, $pos) < strlen($s)) {
            self::jerr('trailing data after the value', $pos);
        }
        return $item;
    }
}
"#;
