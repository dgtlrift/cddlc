// The runtime: the item model, the error, and the checks the generated types
// use. No Foundation: it builds wherever Swift's standard library does.

/// CDDL's `null` / `nil` (and `undefined`): CBOR or JSON null. Swift's own
/// `nil` means a member is absent, or, for a type that may be null, that it's
/// null.
public enum CddlNull: Hashable, Sendable {
    case null
}

/// A key and its value: a table's entry, or a map's other entry, in the order
/// they're written.
public struct CddlPair<K: Hashable & Sendable, V: Hashable & Sendable>: Hashable, Sendable {
    public var key: K
    public var value: V

    public init(_ key: K, _ value: V) {
        self.key = key
        self.value = value
    }
}

/// A map item's entry.
public typealias CddlEntry = CddlPair<CddlItem, CddlItem>

/// The order a map's other entries were decoded in (dgtlrift/cddlc#136). It
/// takes no part in comparisons or hashing, so a value built in code equals
/// the same value decoded.
public struct CddlWireOrder<T: Sendable>: Hashable, Sendable {
    public var places: [T]

    public init(_ places: [T] = []) {
        self.places = places
    }

    public static func == (_: CddlWireOrder, _: CddlWireOrder) -> Bool { true }

    public func hash(into _: inout Hasher) {}
}

/// A value held on the heap: a member whose type holds the struct again,
/// which a struct can't hold in place.
public final class CddlBox<T: Hashable & Sendable>: Hashable, Sendable {
    public let value: T

    public init(_ value: T) {
        self.value = value
    }

    public static func == (a: CddlBox, b: CddlBox) -> Bool {
        a.value == b.value
    }

    public func hash(into h: inout Hasher) {
        h.combine(value)
    }
}

/// A CBOR or JSON data item, so text and bytes, and integers and floats, stay
/// apart. Two items are equal when their kinds and values are; where they
/// were read doesn't count.
public struct CddlItem: Hashable, Sendable, CustomStringConvertible {
    public indirect enum Kind: Hashable, Sendable {
        case uint(UInt64)
        /// The negative integer `-1 - n`.
        case nint(UInt64)
        /// A float, and its width: 16, 32 or 64.
        case float(Double, width: Int)
        case bool(Bool)
        case null
        case undefined
        case text(String)
        case bytes([UInt8])
        case array([CddlItem])
        case map([CddlEntry])
        case tag(UInt64, CddlItem)
    }

    public var kind: Kind
    /// The byte offset it was read at, when it was decoded.
    public var offset: Int?
    /// A float16's bits as read, so it's written back as it was.
    public var halfBits: UInt16?

    public init(_ kind: Kind, offset: Int? = nil) {
        self.kind = kind
        self.offset = offset
    }

    public static func == (a: CddlItem, b: CddlItem) -> Bool {
        a.kind == b.kind
    }

    public func hash(into h: inout Hasher) {
        h.combine(kind)
    }

    /// Null or undefined.
    public var isNull: Bool {
        switch kind {
        case .null, .undefined: return true
        default: return false
        }
    }

    public var description: String {
        Cddl.diag(self)
    }
}

/// A value that doesn't fit its CDDL type, or input that doesn't decode. The
/// message starts with where: the type and member (`Reading.value: ...`).
///
/// A decode error also says where and why: the path from the root
/// (`$.steps[1].id`), the item's byte offset in the input, the item found
/// there in diagnostic notation, and what was expected. For a choice,
/// `attempts` says why each alternative didn't decode.
public struct CddlError: Error, CustomStringConvertible, Sendable {
    public var message: String
    /// Where it failed, from the root: `.name` or `["a b"]` for a key, `[1]` for an index.
    public var path = "$"
    /// The byte offset of the item at `path` in the input, when known.
    public var offset: Int?
    /// That item, in diagnostic notation: `"x"`, `array(2)`, `h'0102'`.
    public var found: String?
    /// What was expected there: `an unsigned integer`, `member 'id' (Reading)`.
    public var expected: String?
    /// The item was the right type, but broke a control (`.le`, `.size`, ...).
    public var constraint = false
    /// For a choice: why each alternative didn't decode.
    public var attempts: [String] = []

    public init(_ message: String) {
        self.message = message
    }

    public var description: String {
        message
    }
}

/// A `.regexp` pattern's table: whether all of a text matches, over its
/// UTF-8 bytes.
public struct CddlRegexp: Sendable {
    let k: Int
    let cls: [UInt8]
    let trans: [UInt16]
    let accept: [Bool]

    /// The tables as hex (two digits a class, four a state) and `0`/`1` a state.
    public init(k: Int, cls: String, trans: String, accept: String) {
        self.k = k
        self.cls = CddlRegexp.hex(cls, 2).map { UInt8($0) }
        self.trans = CddlRegexp.hex(trans, 4).map { UInt16($0) }
        self.accept = accept.utf8.map { $0 == 49 }
    }

    private static func hex(_ s: String, _ width: Int) -> [Int] {
        var out: [Int] = []
        var n = 0
        var i = 0
        for c in s.utf8 {
            let d = c <= 57 ? Int(c) - 48 : Int(c) - 87
            n = n * 16 + d
            i += 1
            if i == width {
                out.append(n)
                n = 0
                i = 0
            }
        }
        return out
    }

    public func matches(_ s: String) -> Bool {
        var st = 1
        for b in s.utf8 {
            st = Int(trans[st * k + Int(cls[Int(b)])])
            if st == 0 {
                return false
            }
        }
        return accept[st]
    }
}

/// A map's members by key: text keys as themselves, integer keys as their
/// decimal text, in the order the map has them.
public struct CddlMembers {
    public private(set) var keys: [String] = []
    private var items: [String: CddlItem] = [:]

    public subscript(key: String) -> CddlItem? {
        items[key]
    }

    mutating func add(_ key: String, _ item: CddlItem) {
        keys.append(key)
        items[key] = item
    }
}

/// The runtime's functions: items to and from Swift values, each checked.
public enum Cddl {
    // ── Errors ────────────────────────────────────────────────────────────────

    public static func fail(_ at: String, _ msg: String) throws -> Never {
        throw CddlError(at + ": " + msg)
    }

    /// A decode error at `item`: what was expected there, and what was found.
    public static func bad(_ at: String, _ msg: String, _ item: CddlItem, _ expected: String) throws -> Never {
        var e = CddlError(at + ": " + msg)
        e.expected = expected
        e.found = diag(item)
        e.offset = item.offset
        throw e
    }

    /// A value that breaks a control: `step` is the member's step from its type.
    public static func violated(_ at: String, _ msg: String, _ step: String = "") throws -> Never {
        var e = CddlError(at + ": " + msg)
        e.constraint = true
        e.expected = msg
        e.path = "$" + step
        throw e
    }

    /// None of a choice's alternatives takes the item.
    public static func noVariant(_ at: String, _ expected: String, _ item: CddlItem, _ attempts: [String] = []) throws -> Never {
        var e = CddlError(at + ": no variant matches " + kindName(item))
        e.expected = expected
        e.found = diag(item)
        e.offset = item.offset
        e.attempts = attempts
        throw e
    }

    /// Input that isn't well-formed CBOR or JSON.
    static func malformed(_ msg: String, _ pos: Int) throws -> Never {
        var e = CddlError(msg)
        e.expected = "well-formed " + (msg.hasPrefix("json") ? "JSON" : "CBOR")
        e.offset = pos
        throw e
    }

    // ── Paths ─────────────────────────────────────────────────────────────────

    /// Runs `f`, a step down from where the decoder is: an error it throws
    /// gets the step in its path.
    public static func step<T>(_ step: String, _ f: () throws -> T) throws -> T {
        do {
            return try f()
        } catch var e as CddlError {
            e.path = "$" + step + String(e.path.dropFirst())
            throw e
        }
    }

    /// A repeated group's members, read as one record: an error at its member
    /// `[m]` is at `[base + m]`, the member's index in the array; any other at
    /// the group's first member, `[base]`.
    public static func inGroup<T>(_ base: Int, _ f: () throws -> T) throws -> T {
        do {
            return try f()
        } catch var e as CddlError {
            let rest = Array(e.path.utf8.dropFirst())
            var i = 1
            var n = 0
            while i < rest.count, rest[i] >= 48, rest[i] <= 57 {
                n = n * 10 + Int(rest[i] - 48)
                i += 1
            }
            if rest.first == 91, i > 1, i < rest.count, rest[i] == 93 {
                e.path = "$[\(base + n)]" + String(decoding: rest[(i + 1)...], as: UTF8.self)
            } else {
                e.path = "$[\(base)]" + String(decoding: rest, as: UTF8.self)
            }
            throw e
        }
    }

    /// Reads each item with `f`, each a step `[i]` down (`[first + i]`).
    public static func each<T>(_ items: [CddlItem], first: Int = 0, _ f: (CddlItem) throws -> T) throws -> [T] {
        var out: [T] = []
        out.reserveCapacity(items.count)
        for (i, x) in items.enumerated() {
            out.append(try step("[\(first + i)]") { try f(x) })
        }
        return out
    }

    /// Which items of a record each member takes, when the array's length
    /// doesn't say (dgtlrift/cddlc#134): in order, greedily, with
    /// backtracking, as CDDL matches a group. `bounds`: each member's fewest
    /// and most items (nil: no most). `fit(m, i)`: whether item `i` is a value
    /// of member `m`. Returns each member's count, or nil with the furthest
    /// item no member takes (`n` when there are too few).
    public static func match(_ bounds: [(Int, Int?)], _ n: Int, _ fit: (Int, Int) -> Bool) -> ([Int]?, Int) {
        let members = bounds.count
        var need = [Int](repeating: 0, count: members + 1)
        for m in stride(from: members - 1, through: 0, by: -1) { need[m] = need[m + 1] + bounds[m].0 }
        if n < need[0] { return (nil, n) }
        var memo: [Int: Bool] = [:]
        var counts = [Int](repeating: 0, count: members)
        var stuck = 0
        func fits(_ m: Int, _ i: Int) -> Bool {
            let key = m * (n + 1) + i
            if let r = memo[key] { return r }
            let r = fit(m, i)
            memo[key] = r
            return r
        }
        func go(_ m: Int, _ i: Int) -> Bool {
            if m == members {
                if i == n { return true }
                stuck = Swift.max(stuck, i)
                return false
            }
            var cap = n - i - need[m + 1]
            if let most = bounds[m].1 { cap = Swift.min(cap, most) }
            var run = 0
            while run < cap && fits(m, i + run) { run += 1 }
            if run < bounds[m].0 {
                stuck = Swift.max(stuck, i + run)
                return false
            }
            var k = run
            while k >= bounds[m].0 {
                counts[m] = k
                if go(m + 1, i + k) { return true }
                k -= 1
            }
            return false
        }
        return go(0, 0) ? (counts, 0) : (nil, stuck)
    }

    /// A map key's step: `.name`, `["a b"]`, or `[1]` for an integer key.
    public static func keyStep(_ key: CddlItem) -> String {
        switch key.kind {
        case let .text(t): return textStep(t)
        case let .uint(n): return "[\(n)]"
        case let .nint(n): return "[" + nintText(n) + "]"
        default: return "[" + diag(key) + "]"
        }
    }

    /// A text key's step: `.name`, or `["a b"]` when it isn't an identifier.
    public static func textStep(_ k: String) -> String {
        var ident = !k.isEmpty
        for (i, c) in k.utf8.enumerated() {
            let letter = (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c == 95
            let more = (c >= 48 && c <= 57) || c == 45
            if !(letter || (i > 0 && more)) {
                ident = false
                break
            }
        }
        return ident ? "." + k : "[" + jsonQuote(k) + "]"
    }

    /// A JSON string: `"`, `\` and control characters escaped.
    static func jsonQuote(_ s: String) -> String {
        var out = "\""
        for u in s.unicodeScalars {
            switch u {
            case "\"": out += "\\\""
            case "\\": out += "\\\\"
            case "\n": out += "\\n"
            case "\r": out += "\\r"
            case "\t": out += "\\t"
            case "\u{08}": out += "\\b"
            case "\u{0C}": out += "\\f"
            default:
                if u.value < 0x20 {
                    out += "\\u00" + hex2(UInt8(u.value))
                } else {
                    out.unicodeScalars.append(u)
                }
            }
        }
        return out + "\""
    }

    static func hex2(_ b: UInt8) -> String {
        let d = Array("0123456789abcdef".utf8)
        return String(decoding: [d[Int(b >> 4)], d[Int(b & 15)]], as: UTF8.self)
    }

    /// `-1 - n` as decimal text.
    static func nintText(_ n: UInt64) -> String {
        n == UInt64.max ? "-18446744073709551616" : "-\(n + 1)"
    }

    /// An item in short diagnostic notation: `1`, `"x"`, `h'0102'`, `array(2)`.
    public static func diag(_ item: CddlItem) -> String {
        switch item.kind {
        case let .uint(n): return "\(n)"
        case let .nint(n): return nintText(n)
        case let .float(x, _):
            if x.isNaN { return "NaN" }
            if x.isInfinite { return x > 0 ? "Infinity" : "-Infinity" }
            return "\(x)"
        case let .bool(b): return b ? "true" : "false"
        case .null: return "null"
        case .undefined: return "undefined"
        case let .text(t):
            let u = Array(t.utf8)
            var s = String(decoding: u.prefix(32), as: UTF8.self)
            s = s.replacingAll("\\", "\\\\").replacingAll("\"", "\\\"")
            return "\"" + s + (u.count > 32 ? "...\"" : "\"")
        case let .bytes(b):
            return "h'" + b.prefix(16).map(hex2).joined() + (b.count > 16 ? "...'" : "'")
        case let .array(a): return "array(\(a.count))"
        case let .map(m): return "map(\(m.count))"
        case let .tag(n, x): return "\(n)(" + diag(x) + ")"
        }
    }

    // ── Swift values to items ─────────────────────────────────────────────────

    public static func uint(_ n: UInt64) -> CddlItem {
        CddlItem(.uint(n))
    }

    public static func int(_ n: Int64) -> CddlItem {
        n < 0 ? CddlItem(.nint(UInt64(-1 - n))) : CddlItem(.uint(UInt64(n)))
    }

    /// A float16: the nearest one, rounding half to even.
    public static func f16(_ x: Double, _ at: String) throws -> CddlItem {
        guard let bits = halfBits(x) else {
            try fail(at, "too large for a float16")
        }
        var item = CddlItem(.float(half(bits), width: 16))
        item.halfBits = bits
        return item
    }

    public static func f32(_ x: Double) -> CddlItem {
        CddlItem(.float(Double(Float(x)), width: 32))
    }

    public static func f64(_ x: Double) -> CddlItem {
        CddlItem(.float(x, width: 64))
    }

    public static func bool(_ b: Bool) -> CddlItem {
        CddlItem(.bool(b))
    }

    public static func null() -> CddlItem {
        CddlItem(.null)
    }

    /// CDDL null, from `CddlNull.null`.
    public static func null(_ x: CddlNull) -> CddlItem {
        CddlItem(.null)
    }

    public static func text(_ s: String) -> CddlItem {
        CddlItem(.text(s))
    }

    public static func array(_ items: [CddlItem]) -> CddlItem {
        CddlItem(.array(items))
    }

    public static func map(_ pairs: [CddlEntry]) -> CddlItem {
        CddlItem(.map(pairs))
    }

    /// A value of a type or null: null for `nil`, else what `f` makes of it.
    public static func nullable<T>(_ x: T?, _ f: (T) throws -> CddlItem) throws -> CddlItem {
        guard let x = x else { return null() }
        return try f(x)
    }

    /// Sorts a map's entries by their keys' encodings, for deterministic
    /// (dCBOR) output.
    public static func sortPairs(_ pairs: [CddlEntry]) throws -> [CddlEntry] {
        let keyed = try pairs.map { (try keyBytes($0.key), $0) }
        return keyed.sorted { $0.0.lexicographicallyPrecedes($1.0) }.map { $0.1 }
    }

    /// The item with every map's entries in key order, to compare two items
    /// whose maps may list the same members in another order.
    public static func canonical(_ item: CddlItem) throws -> CddlItem {
        switch item.kind {
        case let .array(a):
            return CddlItem(.array(try a.map(canonical)))
        case let .map(m):
            return CddlItem(.map(try sortPairs(m.map { CddlEntry(try canonical($0.key), try canonical($0.value)) })))
        case let .tag(n, x):
            return CddlItem(.tag(n, try canonical(x)))
        default:
            return item
        }
    }

    public static func kindName(_ item: CddlItem) -> String {
        switch item.kind {
        case .uint: return "an unsigned integer"
        case .nint: return "a negative integer"
        case .float: return "a float"
        case .bool: return "a bool"
        case .null, .undefined: return "null"
        case .text: return "text"
        case .bytes: return "a byte string"
        case .array: return "an array"
        case .map: return "a map"
        case .tag: return "a tag"
        }
    }

    public static func mismatch(_ at: String, _ want: String, _ item: CddlItem) throws -> Never {
        try bad(at, "expected " + want + ", got " + kindName(item), item, want)
    }

    /// `item`, if its kind is one of `kinds` ("uint", "nint", "float",
    /// "bool", "null", "text", "bytes"): a choice of primitives (`int /
    /// float`) takes only theirs (dgtlrift/cddlc#505).
    public static func ofKind(_ item: CddlItem, _ kinds: Set<String>, _ want: String, _ at: String) throws -> CddlItem {
        let k: String
        switch item.kind {
        case .uint: k = "uint"
        case .nint: k = "nint"
        case .float: k = "float"
        case .bool: k = "bool"
        case .null, .undefined: k = "null"
        case .text: k = "text"
        case .bytes: k = "bytes"
        default: k = ""
        }
        if kinds.contains(k) { return item }
        if isJSON && ((kinds.contains("bytes") && k == "text")
            || (kinds.contains("float") && (k == "uint" || k == "nint"))) {
            return item
        }
        try mismatch(at, want, item)
    }

    // ── Items to Swift values, each kind checked ──────────────────────────────

    public static func asUint(_ item: CddlItem, _ at: String) throws -> UInt64 {
        guard case let .uint(n) = item.kind else {
            try mismatch(at, "an unsigned integer", item)
        }
        return n
    }

    public static func asInt(_ item: CddlItem, _ at: String) throws -> Int64 {
        switch item.kind {
        case let .uint(n):
            guard n <= UInt64(Int64.max) else {
                try bad(at, "integer out of range", item, "an integer")
            }
            return Int64(n)
        case let .nint(n):
            guard n <= UInt64(Int64.max) else {
                try bad(at, "integer out of range", item, "an integer")
            }
            return -1 - Int64(n)
        default:
            try mismatch(at, "an integer", item)
        }
    }

    public static func asFloat(_ item: CddlItem, _ at: String) throws -> Double {
        switch item.kind {
        case let .float(x, _): return x
        case let .uint(n): return Double(n)
        case let .nint(n): return -1 - Double(n)
        default: try mismatch(at, "a number", item)
        }
    }

    public static func asBool(_ item: CddlItem, _ at: String) throws -> Bool {
        guard case let .bool(b) = item.kind else {
            try mismatch(at, "a bool", item)
        }
        return b
    }

    public static func asText(_ item: CddlItem, _ at: String) throws -> String {
        guard case let .text(s) = item.kind else {
            try mismatch(at, "text", item)
        }
        return s
    }

    public static func asNull(_ item: CddlItem, _ at: String) throws -> CddlNull {
        guard item.isNull else {
            try mismatch(at, "null", item)
        }
        return .null
    }

    /// A value of a type or null: `nil` for null, else what `f` reads.
    public static func orNull<T>(_ item: CddlItem, _ f: (CddlItem) throws -> T) throws -> T? {
        item.isNull ? nil : try f(item)
    }

    /// An integer from its decimal text, as JSON writes a map's integer key.
    static func decimal(_ s: String) -> CddlItem? {
        let u = Array(s.utf8)
        let neg = u.first == 45
        let digits = neg ? Array(u.dropFirst()) : u
        guard !digits.isEmpty, digits.count <= 20, digits.allSatisfy({ $0 >= 48 && $0 <= 57 }),
              digits.count == 1 || digits[0] != 48 else {
            return nil
        }
        guard let n = UInt64(String(decoding: digits, as: UTF8.self)) else { return nil }
        if !neg { return uint(n) }
        return n == 0 ? nil : CddlItem(.nint(n - 1))
    }

    /// An unsigned integer key: the integer, or its decimal text (as JSON writes it).
    public static func asUintKey(_ item: CddlItem, _ at: String) throws -> UInt64 {
        try asUint(keyItem(item), at)
    }

    /// An integer key: the integer, or its decimal text (as JSON writes it).
    public static func asIntKey(_ item: CddlItem, _ at: String) throws -> Int64 {
        try asInt(keyItem(item), at)
    }

    /// A map key, with an integer key JSON wrote as text read back as the integer.
    public static func keyItem(_ item: CddlItem) -> CddlItem {
        if case let .text(s) = item.kind, var n = decimal(s) {
            n.offset = item.offset
            return n
        }
        return item
    }

    public static func asArray(_ item: CddlItem, _ at: String) throws -> [CddlItem] {
        guard case let .array(a) = item.kind else {
            try mismatch(at, "an array", item)
        }
        return a
    }

    /// A map key as `CddlMembers` keys it: text as itself, an integer as its
    /// decimal text.
    static func memberKey(_ key: CddlItem) -> String? {
        switch key.kind {
        case let .text(t): return t
        case let .uint(n): return "\(n)"
        case let .nint(n): return nintText(n)
        default: return nil
        }
    }

    /// A map item's members by key. A key is text, or an integer.
    public static func asMap(_ item: CddlItem, _ at: String) throws -> CddlMembers {
        var m = CddlMembers()
        for p in try asPairs(item, at) {
            guard let k = memberKey(p.key) else {
                try bad(at, "map keys must be text or integers", p.key, "a text or integer key")
            }
            if m[k] != nil {
                _ = try step(keyStep(p.key)) { () throws -> Int in
                    try bad(at, "duplicate key \"" + k + "\"", p.key, "a key not already in the map")
                }
            }
            m.add(k, p.value)
        }
        return m
    }

    /// Whether a key item is one of a map's named members' keys, by type:
    /// text in `texts`, or an integer whose decimal text is in `ints`.
    public static func isNamedKey(_ key: CddlItem, _ texts: [String], _ ints: [String]) -> Bool {
        switch key.kind {
        case let .text(t): return texts.contains(t)
        case .uint, .nint: return ints.contains(memberKey(key) ?? "")
        default: return false
        }
    }

    /// A map's named members: only the entries whose keys are named members'
    /// keys by type, so a text `"1"` among the other entries isn't the member `1`.
    public static func namedMembers(_ item: CddlItem, _ at: String, _ texts: [String], _ ints: [String]) throws -> CddlMembers {
        var m = CddlMembers()
        for p in try asPairs(item, at) where isNamedKey(p.key, texts, ints) {
            m.add(memberKey(p.key) ?? "", p.value)
        }
        return m
    }

    /// A key read by `f` as a member's key type, or nil if it isn't one: with
    /// several members with computed keys, the next is tried (dgtlrift/cddlc#136).
    public static func tryKey<T>(_ f: () throws -> T) -> T? {
        try? f()
    }

    /// An other entry's key, read by `f`: one of another type is a member the
    /// map doesn't have, as in a struct.
    public static func otherKey<T>(_ value: CddlItem, _ expected: String, _ f: () throws -> T) throws -> T {
        do {
            return try f()
        } catch is CddlError {
            try bad("", expected, value, expected)
        }
    }

    /// A map item's entries, keys and values as items.
    public static func asPairs(_ item: CddlItem, _ at: String) throws -> [CddlEntry] {
        guard case let .map(m) = item.kind else {
            try mismatch(at, "a map", item)
        }
        return m
    }

    /// Fails on the first member the map lacks, at the map.
    public static func requireAll(_ m: CddlMembers, _ keys: [String], _ at: String, _ map: CddlItem) throws {
        for key in keys where m[key] == nil {
            var e = CddlError(at + ": missing member \"" + key + "\"")
            e.expected = "member '" + key + "' (" + at + ")"
            e.found = diag(map)
            e.offset = map.offset
            throw e
        }
    }

    /// Whether an optional member is there: a null counts as absent, unless
    /// the member's type may be null.
    public static func present(_ m: CddlMembers, _ key: String, _ nullable: Bool = false) -> Bool {
        guard let item = m[key] else { return false }
        return nullable || !item.isNull
    }

    /// Fails on a key the map's type doesn't name.
    public static func onlyNamed(_ m: CddlMembers, _ named: [String], _ at: String) throws {
        for k in m.keys where !named.contains(k) {
            var e = CddlError(at + ": unknown member " + k)
            e.expected = "no other members (" + at + ")"
            if let item = m[k] {
                e.found = diag(item)
                e.offset = item.offset
            }
            e.path = "$" + textStep(k)
            throw e
        }
    }

    /// Checks a value decoded from `raw` with `check`: a control it breaks
    /// gets the item it was read from, at its path.
    public static func validating<T>(_ raw: CddlItem, _ v: T, _ check: (T) throws -> Void) throws -> T {
        do {
            try check(v)
            return v
        } catch var e as CddlError {
            if e.constraint, e.found == nil, let item = itemAt(raw, e.path) {
                e.found = diag(item)
                e.offset = item.offset
            }
            throw e
        }
    }

    /// The item at a path (`$.a[1]`) below `item`, through tags.
    static func itemAt(_ start: CddlItem, _ path: String) -> CddlItem? {
        var item = start
        let p = Array(path.utf8)
        var i = 1
        func untagged(_ x: CddlItem) -> CddlItem {
            var x = x
            // A tag's content is reported at its tag: the item the path names.
            while case let .tag(_, inner) = x.kind {
                x = CddlItem(inner.kind, offset: x.offset)
            }
            return x
        }
        while i < p.count {
            item = untagged(item)
            if p[i] == 46 {
                // `.name`
                var j = i + 1
                while j < p.count, p[j] != 46, p[j] != 91 { j += 1 }
                let key = String(decoding: p[(i + 1)..<j], as: UTF8.self)
                i = j
                guard let v = entry(item, { $0.kind == .text(key) }) else { return nil }
                item = v
            } else if p[i] == 91, i + 1 < p.count, p[i + 1] == 34 {
                // `["key"]`: a JSON string
                var j = i + 2
                var key: [UInt8] = []
                while j < p.count, p[j] != 34 {
                    if p[j] == 92, j + 1 < p.count {
                        j += 1
                        switch p[j] {
                        case 110: key.append(10)
                        case 114: key.append(13)
                        case 116: key.append(9)
                        case 98: key.append(8)
                        case 102: key.append(12)
                        case 117:
                            let hex = String(decoding: p[(j + 1)..<min(j + 5, p.count)], as: UTF8.self)
                            if let v = UInt32(hex, radix: 16), let u = Unicode.Scalar(v) {
                                key.append(contentsOf: Array(String(Character(u)).utf8))
                            }
                            j += 4
                        default: key.append(p[j])
                        }
                    } else {
                        key.append(p[j])
                    }
                    j += 1
                }
                i = j + 2
                let k = String(decoding: key, as: UTF8.self)
                guard let v = entry(item, { $0.kind == .text(k) }) else { return nil }
                item = v
            } else if p[i] == 91 {
                // `[n]`
                var j = i + 1
                while j < p.count, p[j] != 93 { j += 1 }
                let digits = String(decoding: p[(i + 1)..<j], as: UTF8.self)
                i = j + 1
                guard let n = decimal(digits) else { return nil }
                if case let .array(a) = item.kind {
                    guard case let .uint(idx) = n.kind, idx < a.count else { return nil }
                    item = a[Int(idx)]
                } else {
                    guard let v = entry(item, { $0.kind == n.kind }) else { return nil }
                    item = v
                }
            } else {
                return nil
            }
        }
        return untagged(item)
    }

    /// A map item's value for the first key `is` takes.
    static func entry(_ map: CddlItem, _ is: (CddlItem) -> Bool) -> CddlItem? {
        guard case let .map(m) = map.kind else { return nil }
        return m.first(where: { `is`($0.key) })?.value
    }

    // ── Checks ────────────────────────────────────────────────────────────────

    /// Whether no bit outside `mask` is set in the bytes `s`.
    public static func bitsIn(_ s: [UInt8], _ mask: [UInt8]) -> Bool {
        for (i, b) in s.enumerated() {
            let m = i < mask.count ? mask[i] : 0
            if b & ~m != 0 {
                return false
            }
        }
        return true
    }

    /// Whether the bytes are well-formed UTF-8.
    static func utf8Valid(_ b: ArraySlice<UInt8>) -> Bool {
        var i = b.startIndex
        while i < b.endIndex {
            let c = b[i]
            if c < 0x80 {
                i += 1
                continue
            }
            let n: Int
            var lo: UInt8 = 0x80
            var hi: UInt8 = 0xBF
            switch c {
            case 0xC2...0xDF: n = 1
            case 0xE0: n = 2; lo = 0xA0
            case 0xE1...0xEC, 0xEE...0xEF: n = 2
            case 0xED: n = 2; hi = 0x9F
            case 0xF0: n = 3; lo = 0x90
            case 0xF1...0xF3: n = 3
            case 0xF4: n = 3; hi = 0x8F
            default: return false
            }
            if b.endIndex - i <= n { return false }
            for k in 1...n {
                let x = b[i + k]
                if k == 1 ? (x < lo || x > hi) : (x < 0x80 || x > 0xBF) { return false }
            }
            i += n + 1
        }
        return true
    }

    // ── float16 ───────────────────────────────────────────────────────────────

    /// A float16's value.
    public static func half(_ h: UInt16) -> Double {
        let e = Int((h >> 10) & 0x1f)
        let m = Double(h & 0x3ff)
        var v: Double
        if e == 0 {
            v = m * Double(sign: .plus, exponent: -24, significand: 1)
        } else if e == 31 {
            v = m == 0 ? .infinity : .nan
        } else {
            v = (m + 1024) * Double(sign: .plus, exponent: e - 25, significand: 1)
        }
        return h & 0x8000 != 0 ? -v : v
    }

    /// The bits of the float16 nearest `x`, or nil when it's too large for one.
    public static func halfBits(_ x: Double) -> UInt16? {
        if x.isNaN { return 0x7e00 }
        let sign: UInt16 = x.sign == .minus ? 0x8000 : 0
        let a = abs(x)
        if a.isInfinite { return sign | 0x7c00 }
        // Below 2^-14, a subnormal: a multiple of 2^-24.
        let sub = (a * 16777216.0).rounded(.toNearestOrEven)
        if sub < 1024 { return sign | UInt16(sub) }
        var e = Int(a.exponent)
        var mant = ((a.significand - 1) * 1024).rounded(.toNearestOrEven)
        if mant >= 1024 {
            mant = 0
            e += 1
        }
        if e > 15 { return nil }
        return sign | UInt16(e + 15) << 10 | UInt16(mant)
    }
}

extension String {
    func replacingAll(_ a: String, _ b: String) -> String {
        guard !a.isEmpty else { return self }
        let s = Array(utf8)
        let p = Array(a.utf8)
        var out: [UInt8] = []
        var i = 0
        while i < s.count {
            if i + p.count <= s.count, Array(s[i..<(i + p.count)]) == p {
                out.append(contentsOf: b.utf8)
                i += p.count
            } else {
                out.append(s[i])
                i += 1
            }
        }
        return String(decoding: out, as: UTF8.self)
    }
}
