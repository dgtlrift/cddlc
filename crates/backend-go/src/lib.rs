/// Go backend for cddlc.
///
/// Emits a Go module:
///   <module>-cbor/
///     go.mod               ← module + github.com/fxamacker/cbor/v2 (CBOR only)
///     <pkg>.go             ← types + MarshalCBOR/UnmarshalCBOR (or the JSON pair)
///     <pkg>_test.go        ← `go test` roundtrip tests
///
/// Every type implements the format's marshaler interfaces, so it nests in other
/// Go types and works with `cbor.Marshal` / `json.Marshal` directly. Maps are
/// written in schema order (not Go's map order), every decoded value has its
/// CBOR/JSON type checked, and CDDL constraints are checked on encode and decode.
use cddlc_codegen::{
    to_pascal_case, Backend, CodegenError, CodegenOptions, CodegenOutput, GeneratedFile,
    IndentWriter,
};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, FieldKey, IrModule, LiteralValue, MapDef,
    Occurrence, Primitive, StructDef, TypeDef, TypeRef,
};

/// The fxamacker/cbor release generated CBOR modules require: v2.9.0 needs Go
/// 1.20, so a distribution's Go builds them (Ubuntu 24.04 has 1.22); v2.10.0
/// needs 1.24.
pub const FXAMACKER_CBOR_VERSION: &str = "v2.9.0";

pub struct GoBackend;

impl Backend for GoBackend {
    fn language_name(&self) -> &str {
        "Go"
    }
    fn file_extension(&self) -> &str {
        "go"
    }

    fn generate(
        &self,
        module: &IrModule,
        opts: &CodegenOptions,
    ) -> Result<CodegenOutput, CodegenError> {
        // A type whose name would be another's, whatever its case, is
        // `<name>-2` (dgtlrift/cddlc#437).
        let unclashed = cddlc_codegen::unclash_type_names(module);
        let module = &unclashed;
        cddlc_codegen::check_rest_keys(module, opts, "Go", true)?;
        cddlc_codegen::check_several_rests(module, "Go", opts)?;

        // Members and variants held through a pointer (dgtlrift/cddlc#221).
        POINTERS.with(|p| *p.borrow_mut() = pointer_items(module));
        let name = module.name.as_str();
        let dir = format!("{name}-{}", fmt_tag(opts));
        let pkg = go_package_name(name, opts.namespace.as_deref());
        Ok(CodegenOutput {
            files: vec![
                GeneratedFile {
                    path: format!("{dir}/go.mod"),
                    content: emit_go_mod(&dir, opts),
                },
                GeneratedFile {
                    path: format!("{dir}/{pkg}.go"),
                    content: emit_source(module, &pkg, opts),
                },
                GeneratedFile {
                    path: format!("{dir}/{pkg}_test.go"),
                    content: emit_tests(module, &pkg, opts),
                },
            ],
        })
    }
}

/// A map member's key in the generated code: its text; an integer key as a
/// `uint64` / `int64` (as fxamacker/cbor decodes it), or in JSON as its
/// decimal text (dgtlrift/cddlc#176).
fn go_key(key: &FieldKey, opts: &CodegenOptions) -> String {
    match key {
        FieldKey::Text(t) => go_str(t),
        _ if opts.is_json() => go_str(&cddlc_codegen::field_key_json(key)),
        FieldKey::Uint(n) => format!("uint64({n})"),
        FieldKey::Int(n) if *n >= 0 => format!("uint64({n})"),
        FieldKey::Int(n) => format!("int64({n})"),
    }
}

/// Exported names the generated package's runtime defines (`type Null
/// struct{}`, the CDDL nil). A rule whose type would take one gets a trailing
/// `_` instead, which no rule's name can produce (dgtlrift/cddlc#149).
// `RawItem` is the runtime's type for `any` (dgtlrift/cddlc#178).
const RESERVED_TYPES: &[&str] = &["Null", "RawItem"];

/// The Go type name of a rule.
pub fn go_type_name(name: &str) -> String {
    let n = to_pascal_case(name);
    if RESERVED_TYPES.contains(&n.as_str()) {
        format!("{n}_")
    } else {
        n
    }
}

fn fmt_tag(opts: &CodegenOptions) -> &'static str {
    if opts.is_json() {
        "json"
    } else {
        "cbor"
    }
}

/// The Go package name for a module: lowercase letters and digits only
/// (`iot_sensor` → `iotsensor`), or `--namespace` when given.
pub fn go_package_name(module: &str, namespace: Option<&str>) -> String {
    let src = namespace.unwrap_or(module);
    let mut s: String = src
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    if s.is_empty() || s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert(0, 'p');
    }
    s
}

/// The Go name of a struct member: PascalCase, renamed when it would clash
/// with a method every generated type has.
pub fn go_field_name(name: &str) -> String {
    let n = to_pascal_case(name);
    match n.as_str() {
        "Encode" | "Validate" | "MarshalCBOR" | "UnmarshalCBOR" | "MarshalJSON"
        | "UnmarshalJSON" => format!("{n}_"),
        _ => n,
    }
}

/// The Go name of an enum's kind constant for a variant (`StatusKindOk`).
pub fn go_kind_const(enum_name: &str, variant: &str) -> String {
    format!(
        "{}Kind{}",
        to_pascal_case(enum_name),
        to_pascal_case(variant)
    )
}

/// A Go interpreted string literal.
pub fn go_str(s: &str) -> String {
    cddlc_codegen::string_literal(s, cddlc_codegen::StringSyntax::Go)
}

/// A Go byte slice literal (`[]byte{0xca, 0xfe}`).
fn go_bytes_lit(b: &[u8]) -> String {
    format!(
        "[]byte{{{}}}",
        b.iter()
            .map(|x| format!("0x{x:02x}"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// A Go string literal holding these bytes (`"\x01\x02"`).
fn go_bytes_str(b: &[u8]) -> String {
    let mut out = String::from("\"");
    for x in b {
        out.push_str(&format!("\\x{x:02x}"));
    }
    out.push('"');
    out
}

/// Go is tab-indented: turn each 4-space indent step into a tab. The file ends
/// in exactly one newline, as gofmt leaves it.
fn tabify(s: String) -> String {
    let s = format!("{}\n", s.trim_end());
    let mut out = String::with_capacity(s.len());
    for line in s.split_inclusive('\n') {
        let spaces = line.len() - line.trim_start_matches(' ').len();
        out.push_str(&"\t".repeat(spaces / 4));
        out.push_str(&line[spaces - spaces % 4..]);
    }
    out
}

fn header(w: &mut IndentWriter, opts: &CodegenOptions) {
    // The form Go tools recognise as generated code.
    w.line("// Code generated by cddlc. DO NOT EDIT.");
    w.blank();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
}

// ── go.mod ────────────────────────────────────────────────────────────────────

fn emit_go_mod(dir: &str, opts: &CodegenOptions) -> String {
    let mut s = String::new();
    s.push_str(&cddlc_codegen::header_text(
        opts,
        cddlc_codegen::CommentStyle::Slash,
    ));
    s.push_str("// Run `go mod tidy` once to fetch the dependencies and write go.sum.\n");
    s.push_str(&format!("module {dir}\n\ngo 1.21\n"));
    if !opts.is_json() {
        s.push_str(&format!(
            "\nrequire github.com/fxamacker/cbor/v2 {FXAMACKER_CBOR_VERSION}\n"
        ));
    }
    s
}

// ── Runtime helpers emitted into every package ────────────────────────────────

/// Helpers shared by both formats: value kinds, the ordered map encoder, and
/// type-checked primitive decoders.
const COMMON_HELPERS: &str = r#"// Null is a CDDL nil: CBOR or JSON null.
type Null struct{}

// rawKind is the type of an encoded value, read from its first byte.
type rawKind int

const (
	kindOther rawKind = iota
	kindUint
	kindNint
	kindBytes
	kindText
	kindArray
	kindMap
	kindTag
	kindFloat
	kindBool
	kindNull
)

var kindNames = [...]string{"an unknown value", "an unsigned integer", "a negative integer", "a byte string", "text", "an array", "a map", "a tag", "a float", "a bool", "null"}

// DecodeError says why a value didn't decode (dgtlrift/cddlc#164): where
// (Path from the root, `$.steps[1].ok`; Offset, the item's byte offset in
// CBOR, when HasOffset), the item Found there (diagnostic notation) and what
// was Expected. Constraint: the item was the right type, but broke a control
// (`.le`, `.size`, ...). Attempts: for a choice, why each alternative didn't.
type DecodeError struct {
	Path       string
	Offset     int
	HasOffset  bool
	Found      string
	Expected   string
	Constraint bool
	Attempts   []string
	// wellFormed: the bytes weren't one well-formed item; no offset is found.
	wellFormed bool
}

func (e *DecodeError) Error() string {
	what := e.Expected
	if !e.Constraint {
		what = "expected " + what
	}
	m := e.Path + ": " + what
	if e.Found != "" {
		m += ", found " + e.Found
	}
	return m
}

// decErr: the item r isn't what was expected. Its path is `$`, the item
// itself; each enclosing item adds its step (within).
func decErr(r []byte, expected string) error {
	return &DecodeError{Path: "$", Expected: expected, Found: diag(r)}
}

// constraintErr: a value broke a control; found is the value, as diagnostic notation.
func constraintErr(found, msg string) error {
	return &DecodeError{Path: "$", Expected: msg, Found: found, Constraint: true}
}

// within: err, from decoding the item at step seg (`.name`, `[1]`,
// `["a b"]`) of the one being decoded, with that step in its path.
func within(seg string, err error) error {
	if err == nil {
		return nil
	}
	var de *DecodeError
	if errors.As(err, &de) {
		c := *de
		c.Path = "$" + seg + strings.TrimPrefix(de.Path, "$")
		return &c
	}
	return &DecodeError{Path: "$" + seg, Expected: err.Error()}
}

// maskFits: no bit of v is set outside mask (`.bits`, dgtlrift/cddlc#107).
func maskFits(v, mask []byte) bool {
	for i, b := range v {
		var k byte
		if i < len(mask) {
			k = mask[i]
		}
		if b&^k != 0 {
			return false
		}
	}
	return true
}

// inGroup: err, from a repeated group's members read as one record (its
// path `$[m]...`), at the member's index in the array: `$[base+m]...`.
func inGroup(base int, err error) error {
	var de *DecodeError
	if !errors.As(err, &de) || !strings.HasPrefix(de.Path, "$[") {
		return err
	}
	end := strings.IndexByte(de.Path, ']')
	m, perr := strconv.Atoi(de.Path[2:end])
	if perr != nil {
		return err
	}
	c := *de
	c.Path = fmt.Sprintf("$[%d]", base+m) + de.Path[end+1:]
	return &c
}

// pathSeg: a map key as a step of a path: `.name`, `[1]` or `["a b"]`.
func pathSeg(k any) string {
	switch v := k.(type) {
	case string:
		if isName(v) {
			return "." + v
		}
		return "[" + quoteJSON(v) + "]"
	case uint64, int64, int, uint32, int32:
		return fmt.Sprintf("[%d]", v)
	}
	return "[" + diagValue(k) + "]"
}

// quoteJSON: s as a JSON string: `"`, `\` and control characters escaped,
// so every language's paths agree (dgtlrift/cddlc#164).
func quoteJSON(s string) string {
	var b strings.Builder
	b.WriteByte('"')
	for _, c := range s {
		switch {
		case c == '"':
			b.WriteString(`\"`)
		case c == '\\':
			b.WriteString(`\\`)
		case c == '\n':
			b.WriteString(`\n`)
		case c == '\r':
			b.WriteString(`\r`)
		case c == '\t':
			b.WriteString(`\t`)
		case c == '\b':
			b.WriteString(`\b`)
		case c == '\f':
			b.WriteString(`\f`)
		case c < 0x20:
			fmt.Fprintf(&b, `\u%04x`, c)
		default:
			b.WriteRune(c)
		}
	}
	b.WriteByte('"')
	return b.String()
}

func isName(s string) bool {
	for i, c := range s {
		letter := c == '_' || (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z')
		if !letter && (i == 0 || !(c == '-' || (c >= '0' && c <= '9'))) {
			return false
		}
	}
	return s != ""
}

// diagValue: a short diagnostic notation (RFC 8949 section 8) of a value.
func diagValue(v any) string {
	switch x := v.(type) {
	case nil:
		return "null"
	case bool:
		return strconv.FormatBool(x)
	case uint64, int64, int, uint32, int32, uint8:
		return fmt.Sprintf("%d", x)
	case float64:
		return floatText(x)
	case float32:
		return floatText(float64(x))
	case json.Number:
		return string(x)
	case string:
		q := x
		more := ""
		if r := []rune(q); len(r) > 32 {
			q, more = string(r[:32]), "..."
		}
		q = strings.ReplaceAll(strings.ReplaceAll(q, "\\", "\\\\"), "\"", "\\\"")
		return "\"" + q + more + "\""
	case []byte:
		more := ""
		if len(x) > 16 {
			x, more = x[:16], "..."
		}
		return fmt.Sprintf("h'%x%s'", x, more)
	case []any:
		return fmt.Sprintf("array(%d)", len(x))
	case map[any]any:
		return fmt.Sprintf("map(%d)", len(x))
	case map[string]any:
		return fmt.Sprintf("map(%d)", len(x))
	}
	return diagOther(v)
}

// floatText: a float as Python writes it (`1.5`, `0.0`, `1e+16`), so every
// language's report agrees.
func floatText(f float64) string {
	switch {
	case math.IsNaN(f):
		return "nan"
	case math.IsInf(f, 1):
		return "inf"
	case math.IsInf(f, -1):
		return "-inf"
	}
	s := strconv.FormatFloat(f, 'g', -1, 64)
	if !strings.ContainsAny(s, ".e") {
		s += ".0"
	}
	return s
}

func mismatch(at, want string, r []byte) error { return decErr(r, want) }

// mapEncoder collects a map's members in schema order.
type mapEncoder struct {
	keys []mapKey
	vals [][]byte
	err  error
}

func (e *mapEncoder) put(key mapKey) func([]byte, error) {
	return func(b []byte, err error) {
		if e.err != nil {
			return
		}
		if err != nil {
			e.err = fmt.Errorf("%v: %w", key, err)
			return
		}
		e.keys = append(e.keys, key)
		e.vals = append(e.vals, b)
	}
}

func (e *mapEncoder) finish() ([]byte, error) {
	if e.err != nil {
		return nil, e.err
	}
	return encodeMap(e.keys, e.vals)
}

// finishArray writes the members' values as an array, in order: a record.
func (e *mapEncoder) finishArray() ([]byte, error) {
	if e.err != nil {
		return nil, e.err
	}
	return encodeArray(e.vals)
}

func encodeEach[T any](items []T, f func(T) ([]byte, error)) ([]byte, error) {
	out := make([][]byte, 0, len(items))
	for i, it := range items {
		b, err := f(it)
		if err != nil {
			return nil, fmt.Errorf("[%d]: %w", i, err)
		}
		out = append(out, b)
	}
	return encodeArray(out)
}

// encodeFlat writes the members of each item's array inline, in one array:
// an array of a repeated group (`[* (a: uint, b: tstr)]`).
func encodeFlat[T any](items []T, f func(T) ([]byte, error)) ([]byte, error) {
	out := make([][]byte, 0, len(items))
	for i, it := range items {
		b, err := f(it)
		if err != nil {
			return nil, fmt.Errorf("[%d]: %w", i, err)
		}
		members, err := decodeArray(b, fmt.Sprintf("[%d]", i))
		if err != nil {
			return nil, err
		}
		for _, m := range members {
			out = append(out, []byte(m))
		}
	}
	return encodeArray(out)
}

// decodeFlat reads an array of a repeated group of n members: one array of
// the members of each group, in turn.
func decodeFlat(r []byte, n int, at string) ([][]byte, error) {
	items, err := decodeArray(r, at)
	if err != nil {
		return nil, err
	}
	if len(items)%n != 0 {
		return nil, decErr(r, fmt.Sprintf("groups of %d items", n))
	}
	out := make([][]byte, 0, len(items)/n)
	for i := 0; i < len(items); i += n {
		group := make([][]byte, 0, n)
		for _, m := range items[i : i+n] {
			group = append(group, []byte(m))
		}
		b, err := encodeArray(group)
		if err != nil {
			return nil, err
		}
		out = append(out, b)
	}
	return out, nil
}

func decodeMap(r []byte, at string) (map[mapKey]raw, error) {
	if kindOf(r) != kindMap {
		return nil, mismatch(at, "a map", r)
	}
	return splitMap(r)
}

func decodeArray(r []byte, at string) ([]raw, error) {
	if kindOf(r) != kindArray {
		return nil, mismatch(at, "an array", r)
	}
	return splitArray(r)
}

// decInto decodes r into v: a named type's error is already relative to r.
func decInto(r []byte, at string, v any) error {
	if err := unmarshalItem(r, v); err != nil {
		var de *DecodeError
		if errors.As(err, &de) {
			return de
		}
		return decErr(r, "a value of its type ("+err.Error()+")")
	}
	return nil
}

func decUint(r []byte, at string) (uint64, error) {
	if kindOf(r) != kindUint {
		return 0, mismatch(at, "an unsigned integer", r)
	}
	var v uint64
	return v, decInto(r, at, &v)
}

func decInt(r []byte, at string) (int64, error) {
	if k := kindOf(r); k != kindUint && k != kindNint {
		return 0, mismatch(at, "an integer", r)
	}
	var v int64
	return v, decInto(r, at, &v)
}

func decFloat64(r []byte, at string) (float64, error) {
	switch kindOf(r) {
	case kindFloat:
		var v float64
		return v, decInto(r, at, &v)
	case kindUint:
		u, err := decUint(r, at)
		return float64(u), err
	case kindNint:
		i, err := decInt(r, at)
		return float64(i), err
	}
	return 0, mismatch(at, "a number", r)
}

// decChoice reads a choice of primitive types: the first alternative that
// accepts r, as that alternative's Go type.
func decChoice(r []byte, at string, alts ...func([]byte, string) (any, error)) (any, error) {
	var attempts []string
	for _, alt := range alts {
		v, err := alt(r, at)
		if err == nil {
			return v, nil
		}
		attempts = append(attempts, err.Error())
	}
	return nil, &DecodeError{Path: "$", Expected: "one of the choice's alternatives", Found: diag(r), Attempts: attempts}
}

// asAny adapts a typed decoder to decChoice.
func asAny[T any](dec func([]byte, string) (T, error)) func([]byte, string) (any, error) {
	return func(r []byte, at string) (any, error) { return dec(r, at) }
}

func decFloat32(r []byte, at string) (float32, error) {
	f, err := decFloat64(r, at)
	return float32(f), err
}

func decBool(r []byte, at string) (bool, error) {
	if kindOf(r) != kindBool {
		return false, mismatch(at, "a bool", r)
	}
	var v bool
	return v, decInto(r, at, &v)
}

func decText(r []byte, at string) (string, error) {
	if kindOf(r) != kindText {
		return "", mismatch(at, "text", r)
	}
	var v string
	return v, decInto(r, at, &v)
}

func decNull(r []byte, at string) (Null, error) {
	if kindOf(r) != kindNull {
		return Null{}, mismatch(at, "null", r)
	}
	return Null{}, nil
}

func isNull(r []byte) bool { return kindOf(r) == kindNull }"#;

/// CBOR (fxamacker/cbor): maps and arrays are written by hand so members keep
/// schema order; tags are kept raw.
/// `encodeMap` in [`CBOR_HELPERS`]: the entries in the members' order.
const CBOR_ENCODE_MAP: &str = r#"func encodeMap(keys []mapKey, vals [][]byte) ([]byte, error) {
	out := head(5, uint64(len(keys)))
	for i, k := range keys {
		kb, err := marshal(k)
		if err != nil {
			return nil, err
		}
		out = append(out, kb...)
		out = append(out, vals[i]...)
	}
	return out, nil
}"#;

/// `encodeMap` with `--dcbor`: the entries in the order of their encoded keys.
const CBOR_ENCODE_MAP_DCBOR: &str = r#"func encodeMap(keys []mapKey, vals [][]byte) ([]byte, error) {
	kbs := make([][]byte, len(keys))
	for i, k := range keys {
		kb, err := marshal(k)
		if err != nil {
			return nil, err
		}
		kbs[i] = kb
	}
	// dCBOR: in the order of the encoded keys (RFC 8949 §4.2.1).
	order := make([]int, len(keys))
	for i := range order {
		order[i] = i
		for j := i; j > 0 && string(kbs[order[j]]) < string(kbs[order[j-1]]); j-- {
			order[j], order[j-1] = order[j-1], order[j]
		}
	}
	out := head(5, uint64(len(keys)))
	for _, i := range order {
		out = append(out, kbs[i]...)
		out = append(out, vals[i]...)
	}
	return out, nil
}"#;

const CBOR_HELPERS: &str = r#"type raw = cbor.RawMessage

// mapKey is a map member's key: text, or an integer key as uint64 / int64
// (dgtlrift/cddlc#176).
type mapKey = any

// keyText is a key of a map's other entries, which is text.
func keyText(k mapKey, at string) (string, error) {
	s, ok := k.(string)
	if !ok {
		return "", &DecodeError{Path: "$" + pathSeg(k), Expected: "no other members (" + at + ")"}
	}
	return s, nil
}

// splitMap: a CBOR map's members, each value as its own bytes. The items are
// split here, not by fxamacker, which checks a built-in tag's content (tag 1
// around text) and would reject the whole map instead of that member.
func splitMap(r []byte) (map[mapKey]raw, error) {
	_, n, p, ok := cborHead(r, 0)
	if !ok {
		return nil, decErr(r, "a well-formed map")
	}
	m := map[mapKey]raw{}
	for i := 0; (n < 0 && p < len(r) && r[p] != 0xff) || (n >= 0 && i < n); i++ {
		kEnd, ok := cborSkip(r, p)
		if !ok {
			return nil, decErr(r, "a well-formed map")
		}
		vEnd, ok := cborSkip(r, kEnd)
		if !ok {
			return nil, decErr(r, "a well-formed map")
		}
		var k mapKey
		if err := cbor.Unmarshal(r[p:kEnd], &k); err != nil || !hashable(k) {
			return nil, &DecodeError{Path: "$", Expected: "a text or integer key", Found: diag(r[p:kEnd])}
		}
		if _, dup := m[k]; dup {
			return nil, &DecodeError{Path: "$" + pathSeg(k), Expected: "a key the map has once", Found: diag(r[kEnd:vEnd])}
		}
		m[k] = raw(r[kEnd:vEnd])
		p = vEnd
	}
	return m, nil
}

// hashable: whether k can be a Go map's key. A byte string, array or map key
// can't, and would panic splitMap's map instead of failing the decode.
func hashable(k mapKey) (ok bool) {
	defer func() {
		if recover() != nil {
			ok = false
		}
	}()
	_ = map[mapKey]bool{k: true}
	return true
}

// splitArray: a CBOR array's items, each as its own bytes.
func splitArray(r []byte) ([]raw, error) {
	_, n, p, ok := cborHead(r, 0)
	if !ok {
		return nil, decErr(r, "a well-formed array")
	}
	var items []raw
	for i := 0; (n < 0 && p < len(r) && r[p] != 0xff) || (n >= 0 && i < n); i++ {
		end, ok := cborSkip(r, p)
		if !ok {
			return nil, decErr(r, "a well-formed array")
		}
		items = append(items, raw(r[p:end]))
		p = end
	}
	return items, nil
}

// diag: the CBOR item r in short diagnostic notation.
func diag(r []byte) string {
	if len(r) == 0 {
		return ""
	}
	if major, arg, p, ok := cborHead(r, 0); ok && major == 6 {
		return fmt.Sprintf("%d(%s)", arg, diag(r[p:]))
	} else if ok && (major == 4 || major == 5) {
		// From the head: its items aren't decoded (nor their tags checked).
		n := arg
		if n < 0 {
			for n = 0; p < len(r) && r[p] != 0xff; n++ {
				if p, ok = cborSkip(r, p); !ok {
					break
				}
				if major == 5 {
					if p, ok = cborSkip(r, p); !ok {
						break
					}
				}
			}
		}
		if major == 4 {
			return fmt.Sprintf("array(%d)", n)
		}
		return fmt.Sprintf("map(%d)", n)
	}
	var v any
	if err := cbor.Unmarshal(r, &v); err != nil {
		return "h'" + fmt.Sprintf("%x", r[:min(len(r), 16)]) + "'"
	}
	return diagValue(v)
}

func diagOther(v any) string {
	switch x := v.(type) {
	case cbor.Tag:
		return fmt.Sprintf("%d(%s)", x.Number, diagValue(x.Content))
	case cbor.RawTag:
		return fmt.Sprintf("%d(%s)", x.Number, diag(x.Content))
	case big.Int:
		return x.String()
	case *big.Int:
		return x.String()
	}
	return fmt.Sprintf("%v", v)
}

// cborHead: a CBOR item's major type, argument (-1: indefinite length) and
// the offset after its head.
func cborHead(d []byte, pos int) (int, int, int, bool) {
	if pos >= len(d) {
		return 0, 0, 0, false
	}
	ib := d[pos]
	info := int(ib & 31)
	switch {
	case info < 24:
		return int(ib >> 5), info, pos + 1, true
	case info == 31:
		return int(ib >> 5), -1, pos + 1, true
	case info > 27:
		return 0, 0, 0, false
	}
	n := 1 << (info - 24)
	if pos+1+n > len(d) {
		return 0, 0, 0, false
	}
	arg := 0
	for _, b := range d[pos+1 : pos+1+n] {
		arg = arg<<8 | int(b)
	}
	return int(ib >> 5), arg, pos + 1 + n, true
}

// cborSkip: the offset after the CBOR item at pos.
func cborSkip(d []byte, pos int) (int, bool) {
	major, arg, p, ok := cborHead(d, pos)
	if !ok {
		return 0, false
	}
	if major == 6 {
		return cborSkip(d, p)
	}
	if arg < 0 && major >= 2 && major <= 5 {
		for p < len(d) && d[p] != 0xff {
			if p, ok = cborSkip(d, p); !ok {
				return 0, false
			}
		}
		return p + 1, p < len(d)
	}
	switch major {
	case 2, 3:
		return p + arg, p+arg <= len(d)
	case 4, 5:
		n := arg
		if major == 5 {
			n *= 2
		}
		for i := 0; i < n; i++ {
			if p, ok = cborSkip(d, p); !ok {
				return 0, false
			}
		}
	}
	return p, true
}

// offsetAt: the byte offset of the item at path (`$.steps[1].ok`) in d: in a
// map, `.name` and `[1]` are keys; in an array, `[1]` is an index.
func offsetAt(d []byte, path string) (int, bool) {
	pos := 0
	rest := strings.TrimPrefix(path, "$")
	for rest != "" {
		var want any
		var index = -1
		switch {
		case rest[0] == '.':
			end := 1
			for end < len(rest) && rest[end] != '.' && rest[end] != '[' {
				end++
			}
			want, rest = rest[1:end], rest[end:]
		case strings.HasPrefix(rest, "[\""):
			end := strings.Index(rest, "\"]")
			if end < 0 {
				return 0, false
			}
			var s string
			if json.Unmarshal([]byte(rest[1:end+1]), &s) != nil {
				return 0, false
			}
			want, rest = s, rest[end+2:]
		case rest[0] == '[':
			end := strings.IndexByte(rest, ']')
			if end < 0 {
				return 0, false
			}
			n, err := strconv.ParseInt(rest[1:end], 10, 64)
			if err != nil {
				return 0, false
			}
			want, index, rest = n, int(n), rest[end+1:]
		default:
			return 0, false
		}
		major, arg, inner, ok := cborHead(d, pos)
		for ok && major == 6 {
			major, arg, inner, ok = cborHead(d, inner)
		}
		if !ok {
			return 0, false
		}
		switch {
		case major == 4 && index >= 0:
			for i := 0; i < index; i++ {
				if inner, ok = cborSkip(d, inner); !ok {
					return 0, false
				}
			}
			pos = inner
		case major == 5:
			found := false
			for n := 0; (arg < 0 && inner < len(d) && d[inner] != 0xff) || (arg >= 0 && n < arg); n++ {
				end, ok := cborSkip(d, inner)
				if !ok {
					return 0, false
				}
				var k any
				if cbor.Unmarshal(d[inner:end], &k) == nil && sameKey(k, want) {
					pos, found = end, true
					break
				}
				if inner, ok = cborSkip(d, end); !ok {
					return 0, false
				}
			}
			if !found {
				return 0, false
			}
		default:
			return 0, false
		}
	}
	return pos, true
}

func sameKey(k, want any) bool {
	switch w := want.(type) {
	case string:
		s, ok := k.(string)
		return ok && s == w
	case int64:
		switch x := k.(type) {
		case uint64:
			return w >= 0 && x == uint64(w)
		case int64:
			return x == w
		}
	}
	return false
}

// decodeTop reads data, one well-formed item, into v. A type's own decoder
// is called directly: fxamacker would first check built-in tags' content
// (tag 1 around text) and report the whole input instead of where it is.
func decodeTop(data []byte, v any) error {
	if end, ok := cborSkip(data, 0); !ok || end != len(data) {
		var cerr any
		err := cbor.Unmarshal(data, &cerr)
		msg := "the end of the input"
		if err != nil {
			msg = err.Error()
		}
		return &DecodeError{Path: "$", Expected: "well-formed CBOR", Found: msg, wellFormed: true}
	}
	return unmarshalItem(data, v)
}

// unmarshalItem reads r into v, through v's UnmarshalCBOR when it has one.
func unmarshalItem(r []byte, v any) error {
	if u, ok := v.(cbor.Unmarshaler); ok {
		return u.UnmarshalCBOR(r)
	}
	return unmarshal(r, v)
}

// located: err with its byte offset in d, found by its path.
func located(d []byte, err error) error {
	var de *DecodeError
	if !errors.As(err, &de) {
		return &DecodeError{Path: "$", Expected: "well-formed CBOR", Found: err.Error()}
	}
	if de.wellFormed {
		return de
	}
	if off, ok := offsetAt(d, de.Path); ok {
		de.Offset, de.HasOffset = off, true
	}
	return de
}

var encMode = func() cbor.EncMode {
	// A float32 or float64 member keeps its width for infinity and NaN too:
	// the defaults write them as float16, which the schema's #7.26 or #7.27
	// doesn't match (dgtlrift/cddlc#504).
	m, err := cbor.EncOptions{
		NilContainers: cbor.NilContainerAsEmpty,
		InfConvert:    cbor.InfConvertNone,
		NaNConvert:    cbor.NaNConvertNone,
	}.EncMode()
	if err != nil {
		panic(err)
	}
	return m
}()

var decMode = func() cbor.DecMode {
	m, err := cbor.DecOptions{DupMapKey: cbor.DupMapKeyEnforcedAPF}.DecMode()
	if err != nil {
		panic(err)
	}
	return m
}()

func marshal(v any) ([]byte, error) { return encMode.Marshal(v) }

func unmarshal(r []byte, v any) error { return decMode.Unmarshal(r, v) }

// head is a CBOR item head: major type and argument.
func head(major byte, n uint64) []byte {
	m := major << 5
	switch {
	case n < 24:
		return []byte{m | byte(n)}
	case n <= 0xff:
		return []byte{m | 24, byte(n)}
	case n <= 0xffff:
		return []byte{m | 25, byte(n >> 8), byte(n)}
	case n <= 0xffffffff:
		return []byte{m | 26, byte(n >> 24), byte(n >> 16), byte(n >> 8), byte(n)}
	}
	b := []byte{m | 27}
	for s := 56; s >= 0; s -= 8 {
		b = append(b, byte(n>>uint(s)))
	}
	return b
}

func encodeMap(keys []mapKey, vals [][]byte) ([]byte, error) {
	out := head(5, uint64(len(keys)))
	for i, k := range keys {
		kb, err := marshal(k)
		if err != nil {
			return nil, err
		}
		out = append(out, kb...)
		out = append(out, vals[i]...)
	}
	return out, nil
}

func encodeArray(items [][]byte) ([]byte, error) {
	out := head(4, uint64(len(items)))
	for _, it := range items {
		out = append(out, it...)
	}
	return out, nil
}

// tagWith wraps an encoded value in CBOR tag n.
func tagWith(n uint64) func([]byte, error) ([]byte, error) {
	return func(content []byte, err error) ([]byte, error) {
		if err != nil {
			return nil, err
		}
		return marshal(cbor.RawTag{Number: n, Content: content})
	}
}

// untag returns the content of CBOR tag n, or an error if r is not that tag.
func untag(r []byte, n uint64, at string) ([]byte, error) {
	// Read here, not by fxamacker, which checks a built-in tag's content:
	// the content is checked as its type, where it is.
	major, arg, p, ok := cborHead(r, 0)
	if !ok || major != 6 || uint64(arg) != n {
		return nil, decErr(r, fmt.Sprintf("CBOR tag %d", n))
	}
	return r[p:], nil
}

func encBytes(b []byte) ([]byte, error) {
	if b == nil {
		b = []byte{}
	}
	return marshal(b)
}

func encNull() ([]byte, error) { return []byte{0xf6}, nil }

// encOrNull: null when isNil, else what enc writes.
func encOrNull(isNil bool, enc func() ([]byte, error)) ([]byte, error) {
	if isNil {
		return encNull()
	}
	return enc()
}

// encHalf writes a float16 member as a CBOR float16, rounded to nearest even
// (dgtlrift/cddlc#137).
func encHalf(x float32) ([]byte, error) {
	f := math.Float32bits(x)
	sign := uint16(f>>16) & 0x8000
	exp, mant := int(f>>23)&0xff, f&0x7fffff
	var h uint16
	switch e := exp - 127 + 15; {
	case exp == 0xff:
		h = sign | 0x7c00
		if mant != 0 {
			h |= 0x200
		}
	case e >= 0x1f:
		h = sign | 0x7c00
	case e <= 0:
		if e < -10 {
			h = sign
			break
		}
		mant |= 0x800000
		shift := uint(14 - e)
		v, rem, half := mant>>shift, mant&(1<<shift-1), uint32(1)<<(shift-1)
		if rem > half || (rem == half && v&1 == 1) {
			v++
		}
		h = sign | uint16(v)
	default:
		v, rem := uint32(e)<<10|mant>>13, mant&0x1fff
		if rem > 0x1000 || (rem == 0x1000 && v&1 == 1) {
			v++
		}
		h = sign | uint16(v)
	}
	return []byte{0xf9, byte(h >> 8), byte(h)}, nil
}

func decBytes(r []byte, at string) ([]byte, error) {
	if kindOf(r) != kindBytes {
		return nil, mismatch(at, "a byte string", r)
	}
	var b []byte
	if err := decInto(r, at, &b); err != nil {
		return nil, err
	}
	if b == nil {
		b = []byte{}
	}
	return b, nil
}

func kindOf(r []byte) rawKind {
	if len(r) == 0 {
		return kindOther
	}
	b := r[0]
	switch b >> 5 {
	case 0:
		return kindUint
	case 1:
		return kindNint
	case 2:
		return kindBytes
	case 3:
		return kindText
	case 4:
		return kindArray
	case 5:
		return kindMap
	case 6:
		return kindTag
	}
	switch b {
	case 0xf4, 0xf5:
		return kindBool
	case 0xf6, 0xf7:
		return kindNull
	case 0xf9, 0xfa, 0xfb:
		return kindFloat
	}
	return kindOther
}"#;

/// JSON (encoding/json): byte strings are base64url text without padding, and
/// JSON has no tags.
const JSON_HELPERS: &str = r#"type raw = json.RawMessage

// mapKey is a map member's key; a JSON object's keys are text, an integer
// key as its decimal text (dgtlrift/cddlc#176).
type mapKey = string

// keyText is a key of a map's other entries.
func keyText(k mapKey, at string) (string, error) { return k, nil }

func splitMap(r []byte) (map[mapKey]raw, error) {
	var m map[mapKey]raw
	if err := unmarshal(r, &m); err != nil {
		return nil, decErr(r, "a well-formed map")
	}
	return m, nil
}

func splitArray(r []byte) ([]raw, error) {
	var items []raw
	if err := unmarshal(r, &items); err != nil {
		return nil, decErr(r, "a well-formed array")
	}
	return items, nil
}

// diag: the JSON value r, short.
func diag(r []byte) string {
	if len(r) == 0 {
		return ""
	}
	d := json.NewDecoder(bytes.NewReader(r))
	d.UseNumber()
	var v any
	if d.Decode(&v) != nil {
		return string(r[:min(len(r), 32)])
	}
	return diagValue(v)
}

func diagOther(v any) string { return fmt.Sprintf("%v", v) }

func decodeTop(data []byte, v any) error {
	if err := unmarshal(data, v); err != nil {
		var de *DecodeError
		if errors.As(err, &de) {
			return de
		}
		return &DecodeError{Path: "$", Expected: "well-formed JSON", Found: err.Error(), wellFormed: true}
	}
	return nil
}

func unmarshalItem(r []byte, v any) error { return unmarshal(r, v) }

// located: JSON has no byte offsets.
func located(d []byte, err error) error {
	var de *DecodeError
	if !errors.As(err, &de) {
		return &DecodeError{Path: "$", Expected: "well-formed JSON", Found: err.Error()}
	}
	return de
}

func marshal(v any) ([]byte, error) { return json.Marshal(v) }

// encHalf: a float16 member is a JSON number like any float.
func encHalf(x float32) ([]byte, error) { return marshal(x) }

func unmarshal(r []byte, v any) error { return json.Unmarshal(r, v) }

func encodeMap(keys []mapKey, vals [][]byte) ([]byte, error) {
	var buf bytes.Buffer
	buf.WriteByte('{')
	for i, k := range keys {
		if i > 0 {
			buf.WriteByte(',')
		}
		kb, err := json.Marshal(k)
		if err != nil {
			return nil, err
		}
		buf.Write(kb)
		buf.WriteByte(':')
		buf.Write(vals[i])
	}
	buf.WriteByte('}')
	return buf.Bytes(), nil
}

func encodeArray(items [][]byte) ([]byte, error) {
	var buf bytes.Buffer
	buf.WriteByte('[')
	for i, it := range items {
		if i > 0 {
			buf.WriteByte(',')
		}
		buf.Write(it)
	}
	buf.WriteByte(']')
	return buf.Bytes(), nil
}

// tagWith passes the value through: JSON has no tags.
func tagWith(n uint64) func([]byte, error) ([]byte, error) {
	return func(content []byte, err error) ([]byte, error) { return content, err }
}

// untag passes the value through: JSON has no tags.
func untag(r []byte, n uint64, at string) ([]byte, error) { return r, nil }

func encBytes(b []byte) ([]byte, error) {
	return json.Marshal(base64.RawURLEncoding.EncodeToString(b))
}

func encNull() ([]byte, error) { return []byte("null"), nil }

// encOrNull: null when isNil, else what enc writes.
func encOrNull(isNil bool, enc func() ([]byte, error)) ([]byte, error) {
	if isNil {
		return encNull()
	}
	return enc()
}

func decBytes(r []byte, at string) ([]byte, error) {
	s, err := decText(r, at)
	if err != nil {
		return nil, mismatch(at, "base64url text", r)
	}
	b, err := base64.RawURLEncoding.DecodeString(strings.TrimRight(s, "="))
	if err != nil {
		return nil, fmt.Errorf("%s: %w", at, err)
	}
	return b, nil
}

func kindOf(r []byte) rawKind {
	s := bytes.TrimSpace(r)
	if len(s) == 0 {
		return kindOther
	}
	switch c := s[0]; {
	case c == '"':
		return kindText
	case c == '{':
		return kindMap
	case c == '[':
		return kindArray
	case c == 't' || c == 'f':
		return kindBool
	case c == 'n':
		return kindNull
	case c == '-' || (c >= '0' && c <= '9'):
		if bytes.ContainsAny(s, ".eE") {
			return kindFloat
		}
		if c == '-' {
			return kindNint
		}
		return kindUint
	}
	return kindOther
}"#;

// ── Source file ───────────────────────────────────────────────────────────────

fn emit_source(module: &IrModule, pkg: &str, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(4);
    header(&mut w, opts);
    let fmt_label = if opts.is_json() {
        "JSON (RFC 8259)"
    } else {
        "CBOR (RFC 8949)"
    };
    w.line(&format!("// Format: {fmt_label}"));
    if opts.dcbor {
        w.line("// Encoding: deterministic (dCBOR)");
    }
    w.blank();
    w.line(&format!(
        "// Package {pkg} encodes and decodes the types of the {} CDDL schema.",
        module.name
    ));
    w.line(&format!("package {pkg}"));
    w.blank();
    // Tables (`{ * tstr => uint }`) bring their own helpers.
    let tables = module.types.values().any(|d| matches!(d, TypeDef::Map(_)));
    // Records matched by type (dgtlrift/cddlc#134).
    let matched = module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if cddlc_codegen::record_backtracks(s)));
    // Maps with other entries write them in key order.
    let rests = module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if s.rest.is_some()));
    let typed_rests = module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if s.rest.iter().chain(&s.more_rests).any(|r| !text_rest(r))));
    // Maps with several members with computed keys read their entries in
    // wire order (dgtlrift/cddlc#136).
    let several_rests = module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if !s.more_rests.is_empty()));
    let regexps = cddlc_codegen::module_regexps(module);
    w.line("import (");
    if opts.is_json() {
        let mut imps = vec![
            "\"bytes\"",
            "\"encoding/base64\"",
            "\"encoding/json\"",
            "\"errors\"",
            "\"fmt\"",
            "\"math\"",
        ];
        if !regexps.is_empty() {
            imps.push("\"regexp\"");
        }
        if tables {
            imps.push("\"slices\"");
        }
        if rests {
            imps.push("\"sort\"");
        }
        imps.push("\"strconv\"");
        imps.push("\"strings\"");
        for imp in imps {
            w.line(&format!("\t{imp}"));
        }
    } else {
        if tables || typed_rests {
            w.line("\t\"bytes\"");
        }
        w.line("\t\"encoding/json\"");
        w.line("\t\"errors\"");
        w.line("\t\"fmt\"");
        w.line("\t\"math\"");
        w.line("\t\"math/big\"");
        if !regexps.is_empty() {
            w.line("\t\"regexp\"");
        }
        if tables {
            w.line("\t\"slices\"");
        }
        if rests {
            w.line("\t\"sort\"");
        }
        w.line("\t\"strconv\"");
        w.line("\t\"strings\"");
        w.blank();
        w.line("\t\"github.com/fxamacker/cbor/v2\"");
    }
    w.line(")");
    w.blank();
    // `.regexp` (dgtlrift/cddlc#351): all of the text matches.
    if !regexps.is_empty() {
        w.line("var (");
        for (name, pattern, _) in &regexps {
            w.line(&format!(
                "\t{name} = regexp.MustCompile({})",
                go_str(&format!(r"\A(?:{pattern})\z"))
            ));
        }
        w.line(")");
        w.blank();
    }

    for (_, def) in &module.types {
        emit_type(&mut w, def, module, opts);
        w.blank();
    }

    w.line("// ── Format helpers ──────────────────────────────────────────────────────────");
    w.blank();
    let helpers = if opts.is_json() {
        JSON_HELPERS.to_owned()
    } else if opts.dcbor {
        // dCBOR: a map's entries in the order of their encoded keys, other
        // entries' among the named members' too (dgtlrift/cddlc#506).
        let plain = CBOR_HELPERS.find(CBOR_ENCODE_MAP).expect("encodeMap");
        let mut h = CBOR_HELPERS.to_owned();
        h.replace_range(plain..plain + CBOR_ENCODE_MAP.len(), CBOR_ENCODE_MAP_DCBOR);
        h
    } else {
        CBOR_HELPERS.to_owned()
    };
    for line in helpers.lines().chain([""]).chain(COMMON_HELPERS.lines()) {
        if line.is_empty() {
            w.blank()
        } else {
            w.line(line)
        }
    }
    if cddlc_codegen::module_uses_any(module) {
        let lib = if opts.is_json() { "json" } else { "cbor" };
        let null = if opts.is_json() {
            "RawItem(\"null\")"
        } else {
            "RawItem{0xf6}"
        };
        let any_helper = format!(
            "// RawItem is a data item of any type (CDDL `any`), held as its encoding:\n\
             // decoding keeps the item's bytes, and encoding writes them back unchanged\n\
             // (dgtlrift/cddlc#178). Empty is `null`.\n\
             type RawItem = {lib}.RawMessage\n\
             \n\
             // decItem is r's own copy: r points into the input.\n\
             func decItem(r []byte, at string) (RawItem, error) {{\n\
             \tif len(r) == 0 {{\n\
             \t\treturn {null}, nil\n\
             \t}}\n\
             \treturn append(RawItem(nil), r...), nil\n\
             }}"
        );
        for line in [""].into_iter().chain(any_helper.lines()) {
            if line.is_empty() {
                w.blank()
            } else {
                w.line(line)
            }
        }
    }
    if matched {
        for line in [""].into_iter().chain(MATCH_HELPER.lines()) {
            if line.is_empty() {
                w.blank()
            } else {
                w.line(line)
            }
        }
    }
    if rests {
        for line in [""].into_iter().chain(SORTED_KEYS_HELPER.lines()) {
            if line.is_empty() {
                w.blank()
            } else {
                w.line(line)
            }
        }
    }
    if several_rests {
        let helper = if opts.is_json() {
            JSON_MAP_KEY_ORDER_HELPER
        } else {
            MAP_KEY_ORDER_HELPER
        };
        for line in [""].into_iter().chain(helper.lines()) {
            if line.is_empty() {
                w.blank()
            } else {
                w.line(line)
            }
        }
    }
    if typed_rests {
        for line in [""].into_iter().chain(ENCODED_KEY_ORDER_HELPER.lines()) {
            if line.is_empty() {
                w.blank()
            } else {
                w.line(line)
            }
        }
    }
    if tables {
        let entries = if opts.is_json() {
            JSON_TABLE_HELPERS
        } else {
            CBOR_TABLE_HELPERS
        };
        for line in [""]
            .into_iter()
            .chain(TABLE_HELPERS.lines())
            .chain([""])
            .chain(entries.lines())
        {
            if line.is_empty() {
                w.blank()
            } else {
                w.line(line)
            }
        }
    }
    tabify(w.finish())
}

fn emit_type(w: &mut IndentWriter, def: &TypeDef, module: &IrModule, opts: &CodegenOptions) {
    match def {
        TypeDef::Struct(s) => emit_struct(w, s, module, opts),
        TypeDef::Enum(e) => emit_enum(w, e, opts),
        TypeDef::Array(a) => emit_array(w, a, flat_width(a, module), opts),
        TypeDef::Alias(a) => emit_alias(w, a, opts),
        TypeDef::Map(m) => emit_map(w, m, opts),
    }
}

fn marshal_name(opts: &CodegenOptions) -> &'static str {
    if opts.is_json() {
        "MarshalJSON"
    } else {
        "MarshalCBOR"
    }
}

fn unmarshal_name(opts: &CodegenOptions) -> &'static str {
    if opts.is_json() {
        "UnmarshalJSON"
    } else {
        "UnmarshalCBOR"
    }
}

fn format_name(opts: &CodegenOptions) -> &'static str {
    if opts.is_json() {
        "JSON"
    } else {
        "CBOR"
    }
}

/// `Encode` and `Decode<T>`, shared by every type.
fn emit_encode_decode(w: &mut IndentWriter, name: &str, opts: &CodegenOptions) {
    let f = format_name(opts);
    w.line(&format!("// Encode returns v as {f}."));
    w.line(&format!(
        "func (v {name}) Encode() ([]byte, error) {{ return marshal(v) }}"
    ));
    w.blank();
    w.line(&format!("// Decode{name} reads a {name} from {f}."));
    w.line(&format!(
        "func Decode{name}(data []byte) ({name}, error) {{"
    ));
    w.indent();
    w.line(&format!("var v {name}"));
    w.line("// A DecodeError says where and why (dgtlrift/cddlc#164).");
    w.line("if err := decodeTop(data, &v); err != nil {");
    w.line("    return v, located(data, err)");
    w.line("}");
    w.line("return v, nil");
    w.dedent();
    w.line("}");
}

/// A Go return statement for an encoded value, wrapped in the type's tag.
fn return_encoded(w: &mut IndentWriter, tag: Option<cddlc_ir::CborTag>, expr: &str) {
    match tag {
        Some(t) => w.line(&format!("return tagWith({})({expr})", t.0)),
        None => w.line(&format!("return {expr}")),
    }
}

/// In an unmarshal method: `r` is the input, its own tag removed.
fn untag_input(w: &mut IndentWriter, tag: Option<cddlc_ir::CborTag>, name: &str) {
    match tag {
        Some(t) => {
            w.line(&format!("r, err := untag(data, {}, {})", t.0, go_str(name)));
            w.line("if err != nil {");
            w.line("    return err");
            w.line("}");
        }
        None => w.line("r := data"),
    }
    // The input, its tag removed: what a missing member's error describes.
    w.line("whole := r");
    w.line("_ = whole");
}

// ── Types ─────────────────────────────────────────────────────────────────────

/// Struct fields as gofmt lays them out: names padded to a common width within
/// each run of fields that no comment interrupts.
fn emit_fields(w: &mut IndentWriter, fields: &[(Option<&str>, String, String)]) {
    let mut i = 0;
    while i < fields.len() {
        // A run starts at a field (with or without a doc) and continues over
        // fields without one.
        let mut j = i + 1;
        while j < fields.len() && fields[j].0.is_none() {
            j += 1;
        }
        let width = fields[i..j].iter().map(|f| f.1.len()).max().unwrap_or(0);
        for (k, (doc, name, ty)) in fields[i..j].iter().enumerate() {
            if k == 0 {
                cddlc_codegen::emit_doc_lines(w, *doc, cddlc_codegen::DocStyle::Line("//"));
            }
            w.line(&format!("{name:<width$} {ty}"));
        }
        i = j;
    }
}

fn go_primitive(p: &Primitive) -> &'static str {
    match p {
        Primitive::Bool => "bool",
        Primitive::Null | Primitive::Undefined => "Null",
        Primitive::Uint => "uint64",
        Primitive::Int => "int64",
        Primitive::Float16 | Primitive::Float32 => "float32",
        Primitive::Float64 | Primitive::Float => "float64",
        Primitive::Tstr => "string",
        Primitive::Bstr => "[]byte",
        // The item's encoding (dgtlrift/cddlc#178).
        Primitive::Any => "RawItem",
    }
}

/// The other alternative of a choice of one type and `null`.
fn or_null(cs: &[TypeRef]) -> Option<&TypeRef> {
    let is_null = |t: &TypeRef| matches!(t, TypeRef::Primitive(Primitive::Null));
    match cs {
        [a, b] if is_null(b) && !is_null(a) => Some(a),
        [a, b] if is_null(a) && !is_null(b) => Some(b),
        _ => None,
    }
}

pub fn go_type(ty: &TypeRef) -> String {
    match ty {
        TypeRef::Primitive(p) => go_primitive(p).to_owned(),
        TypeRef::Named(n) => go_type_name(n),
        TypeRef::Tagged(_, inner) => go_type(inner),
        // One type or `null`: a pointer to it, nil when null (dgtlrift/cddlc#224).
        TypeRef::Choice(cs) if or_null(cs).is_some() => {
            format!("*{}", go_type(or_null(cs).unwrap()))
        }
        TypeRef::Choice(_) => "any".into(),
    }
}

fn is_repeated(occ: &Occurrence) -> bool {
    matches!(
        occ,
        Occurrence::ZeroOrMore { .. } | Occurrence::OneOrMore { .. } | Occurrence::Bounded { .. }
    )
}

// ── Recursion (dgtlrift/cddlc#221) ───────────────────────────────────────────

thread_local! {
    /// The required members and variants held through a pointer, as (owner,
    /// item) names: set for each `generate`. (An optional member is a pointer
    /// already.)
    static POINTERS: std::cell::RefCell<std::collections::HashSet<(String, String)>> = Default::default();
}

/// Each required member and variant that holds its owner again, by value: a
/// pointer, as a Go type can't contain itself.
fn pointer_items(module: &IrModule) -> std::collections::HashSet<(String, String)> {
    let mut out = std::collections::HashSet::new();
    for (name, def) in &module.types {
        match def {
            TypeDef::Struct(s) => {
                for f in &s.fields {
                    if matches!(f.occurrence, Occurrence::Required)
                        && holds_by_value(name, &f.ty, module)
                    {
                        out.insert((name.to_string(), f.name.to_string()));
                    }
                }
            }
            TypeDef::Enum(e) => {
                for v in &e.variants {
                    if has_payload(v) && holds_by_value(name, &v.ty, module) {
                        out.insert((name.to_string(), v.name.to_string()));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether `ty` holds `from` again by value: through required members,
/// variants and aliases. A slice, a map and an optional member's pointer
/// already hold it elsewhere, so they end a cycle in Go.
fn holds_by_value(from: &str, ty: &TypeRef, module: &IrModule) -> bool {
    fn named(ty: &TypeRef) -> Option<&str> {
        match ty {
            TypeRef::Named(n) => Some(n.as_str()),
            TypeRef::Tagged(_, inner) => named(inner),
            _ => None,
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut stack: Vec<&str> = named(ty).into_iter().collect();
    while let Some(n) = stack.pop() {
        if n == from {
            return true;
        }
        if !seen.insert(n) {
            continue;
        }
        match module.get(n) {
            Some(TypeDef::Struct(s)) => stack.extend(
                s.fields
                    .iter()
                    .filter(|f| matches!(f.occurrence, Occurrence::Required))
                    .filter_map(|f| named(&f.ty)),
            ),
            Some(TypeDef::Enum(e)) => stack.extend(
                e.variants
                    .iter()
                    .filter(|v| has_payload(v))
                    .filter_map(|v| named(&v.ty)),
            ),
            Some(TypeDef::Alias(a)) => stack.extend(named(&a.ty)),
            _ => {}
        }
    }
    false
}

/// Whether `owner`'s required member or variant `item` is a pointer.
fn is_ptr(owner: &str, item: &str) -> bool {
    POINTERS.with(|p| p.borrow().contains(&(owner.to_owned(), item.to_owned())))
}

/// A required member as encoding reads it: through its pointer when it has
/// one (`Validate` has checked it isn't nil).
fn req_value(owner: &str, f: &cddlc_ir::FieldDef, field: &str) -> String {
    if is_ptr(owner, &f.name) {
        format!("*{field}")
    } else {
        field.to_owned()
    }
}

/// Decodes a required member from `raw` into `field`: through a value whose
/// address it takes when the member is a pointer.
fn emit_decode_member(
    w: &mut IndentWriter,
    owner: &str,
    f: &cddlc_ir::FieldDef,
    raw: &str,
    field: &str,
    at: &str,
) {
    if !is_ptr(owner, &f.name) {
        emit_decode(w, &f.ty, raw, field, at);
        return;
    }
    w.line("{");
    w.indent();
    w.line(&format!("var x {}", go_type(&f.ty)));
    emit_decode(w, &f.ty, raw, "x", at);
    w.line(&format!("{field} = &x"));
    w.dedent();
    w.line("}");
}

fn go_field_type(ty: &TypeRef, occ: &Occurrence) -> String {
    let base = go_type(ty);
    match occ {
        Occurrence::Optional => format!("*{base}"),
        o if is_repeated(o) => format!("[]{base}"),
        _ => base,
    }
}

/// A Go expression of type `([]byte, error)` encoding `expr`.
fn enc_expr(ty: &TypeRef, expr: &str) -> String {
    match ty {
        // nil is null; otherwise the value it points at (dgtlrift/cddlc#224).
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "encOrNull({expr} == nil, func() ([]byte, error) {{ return {} }})",
            enc_expr(or_null(cs).unwrap(), &format!("*{expr}"))
        ),
        TypeRef::Primitive(Primitive::Bstr) => format!("encBytes({expr})"),
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined) => "encNull()".into(),
        TypeRef::Primitive(Primitive::Float16) => format!("encHalf({expr})"),
        TypeRef::Primitive(_) | TypeRef::Named(_) | TypeRef::Choice(_) => {
            format!("marshal({expr})")
        }
        TypeRef::Tagged(tag, inner) => format!("tagWith({})({})", tag.0, enc_expr(inner, expr)),
    }
}

/// An encoder for each element of the slice `expr`.
fn enc_each(ty: &TypeRef, expr: &str) -> String {
    format!(
        "encodeEach({expr}, func(x {}) ([]byte, error) {{ return {} }})",
        go_type(ty),
        enc_expr(ty, "x")
    )
}

/// The runtime decoder for a primitive alternative of a choice.
fn prim_decoder(ty: &TypeRef) -> Option<&'static str> {
    Some(match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => "decUint",
            Primitive::Int => "decInt",
            Primitive::Bool => "decBool",
            Primitive::Float16 | Primitive::Float32 => "decFloat32",
            Primitive::Float64 | Primitive::Float => "decFloat64",
            Primitive::Tstr => "decText",
            Primitive::Bstr => "decBytes",
            Primitive::Null | Primitive::Undefined => "decNull",
            Primitive::Any => return None,
        },
        _ => return None,
    })
}

/// Statements setting `dst` (of type `go_type(ty)`) from the encoded `src`, each
/// value's type checked; on failure the enclosing function returns the error.
fn emit_decode(w: &mut IndentWriter, ty: &TypeRef, src: &str, dst: &str, at: &str) {
    // `at`: a Go expression of the step from the enclosing item to this one
    // (`".id"`, `fmt.Sprintf("[%d]", i)`, `""`), added to an error's path.
    let at_lit = "\"\"";
    match ty {
        TypeRef::Primitive(p) => {
            let f = match p {
                Primitive::Uint => "decUint",
                Primitive::Int => "decInt",
                Primitive::Bool => "decBool",
                Primitive::Float16 | Primitive::Float32 => "decFloat32",
                Primitive::Float64 | Primitive::Float => "decFloat64",
                Primitive::Tstr => "decText",
                Primitive::Bstr => "decBytes",
                Primitive::Any => "decItem",
                Primitive::Null | Primitive::Undefined => "decNull",
            };
            w.line("{");
            w.indent();
            // `val`, not `x`: the destination is often a local named `x`.
            w.line(&format!("val, err := {f}({src}, {at_lit})"));
            w.line("if err != nil {");
            w.line(&format!("    return within({at}, err)"));
            w.line("}");
            w.line(&format!("{dst} = val"));
            w.dedent();
            w.line("}");
        }
        // A choice of primitives: each alternative's decoder, in order, so a
        // value comes back as its alternative's type (an `int` as int64).
        // null is nil; otherwise a new value of the type (dgtlrift/cddlc#224).
        TypeRef::Choice(cs) if or_null(cs).is_some() => {
            let t = or_null(cs).unwrap();
            w.line(&format!("if kindOf({src}) == kindNull {{"));
            w.line(&format!("    {dst} = nil"));
            w.line("} else {");
            w.indent();
            // `nv`, not `x`: the destination is often a local named `x`
            // (an optional `text / null`, RFC 9321).
            w.line(&format!("var nv {}", go_type(t)));
            emit_decode(w, t, src, "nv", at);
            w.line(&format!("{dst} = &nv"));
            w.dedent();
            w.line("}");
        }
        TypeRef::Choice(alts) if alts.iter().all(|a| prim_decoder(a).is_some()) => {
            let decs: Vec<String> = alts
                .iter()
                .map(|a| format!("asAny({})", prim_decoder(a).unwrap()))
                .collect();
            w.line("{");
            w.indent();
            w.line(&format!(
                "val, err := decChoice({src}, {at_lit}, {})",
                decs.join(", ")
            ));
            w.line("if err != nil {");
            w.line(&format!("    return within({at}, err)"));
            w.line("}");
            w.line(&format!("{dst} = val"));
            w.dedent();
            w.line("}");
        }
        TypeRef::Named(_) | TypeRef::Choice(_) => {
            w.line(&format!(
                "if err := decInto({src}, {at_lit}, &{dst}); err != nil {{"
            ));
            w.line(&format!("    return within({at}, err)"));
            w.line("}");
        }
        TypeRef::Tagged(tag, inner) => {
            w.line("{");
            w.indent();
            w.line(&format!("r, err := untag({src}, {}, {at_lit})", tag.0));
            w.line("if err != nil {");
            w.line(&format!("    return within({at}, err)"));
            w.line("}");
            emit_decode(w, inner, "r", dst, at);
            w.dedent();
            w.line("}");
        }
    }
}

// ── Constraints ───────────────────────────────────────────────────────────────

/// The primitive under tags, if `ty` is one.
fn base_primitive(ty: &TypeRef) -> Option<&Primitive> {
    match ty {
        TypeRef::Primitive(p) => Some(p),
        TypeRef::Tagged(_, inner) => base_primitive(inner),
        _ => None,
    }
}

fn go_literal(v: &LiteralValue) -> Option<String> {
    Some(match v {
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Uint(n) => n.to_string(),
        LiteralValue::Int(n) => n.to_string(),
        LiteralValue::Float(f) => format!("{f:?}"),
        LiteralValue::Text(s) => go_str(s),
        LiteralValue::Bytes(_) | LiteralValue::Null => return None,
    })
}

/// A Go boolean expression that holds when `x` (a value of primitive `p`)
/// meets the constraint, or `None` when it does not apply.
fn go_check(c: &Constraint, p: &Primitive, x: &str) -> Option<String> {
    let int_like = matches!(p, Primitive::Uint | Primitive::Int);
    let is_uint = matches!(p, Primitive::Uint);
    let len_ok = matches!(p, Primitive::Tstr | Primitive::Bstr);
    match c {
        Constraint::SizeExact(n) if len_ok => Some(format!("len({x}) == {n}")),
        Constraint::SizeRange { min, max } if len_ok => {
            let mut parts = Vec::new();
            if let Some(lo) = min {
                parts.push(format!("len({x}) >= {lo}"));
            }
            if let Some(hi) = max {
                parts.push(format!("len({x}) <= {hi}"));
            }
            (!parts.is_empty()).then(|| parts.join(" && "))
        }
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } if int_like || is_float(p) => {
            let le = if *inclusive { "<=" } else { "<" };
            let mut parts = Vec::new();
            // A uint is never below a negative bound, and Go rejects the comparison;
            // no uint is at or below a negative upper bound.
            if let Some(lo) = min.filter(|lo| !(is_uint && *lo <= 0)) {
                parts.push(format!("{x} >= {lo}"));
            }
            match max {
                Some(hi) if is_uint && *hi < 0 => return Some("false".into()),
                Some(hi) => parts.push(format!("{x} {le} {hi}")),
                None => {}
            }
            (!parts.is_empty()).then(|| parts.join(" && "))
        }
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } if int_like || is_float(p) => {
            let le = if *inclusive { "<=" } else { "<" };
            let mut parts = Vec::new();
            // No int64 reaches a lower bound past its range.
            if min.is_some_and(|lo| matches!(p, Primitive::Int) && lo > i64::MAX as u64) {
                return Some("false".into());
            }
            if let Some(lo) = min.filter(|lo| *lo > 0) {
                parts.push(format!("{x} >= {lo}"));
            }
            // An int64 can't exceed a bound past its range, and Go rejects the comparison.
            if let Some(hi) = max.filter(|hi| is_uint || is_float(p) || *hi <= i64::MAX as u64) {
                parts.push(format!("{x} {le} {hi}"));
            }
            (!parts.is_empty()).then(|| parts.join(" && "))
        }
        Constraint::ValueRangeF64 {
            min,
            max,
            min_inclusive,
            max_inclusive,
        } if is_float(p) => {
            let (ge, le) = cddlc_codegen::float_cmp(*min_inclusive, *max_inclusive);
            let mut parts = Vec::new();
            if let Some(lo) = min {
                parts.push(format!("{x} {ge} {lo:?}"));
            }
            if let Some(hi) = max {
                parts.push(format!("{x} {le} {hi:?}"));
            }
            (!parts.is_empty()).then(|| parts.join(" && "))
        }
        Constraint::Eq(LiteralValue::Bytes(b)) if len_ok => {
            Some(format!("string({x}) == {}", go_bytes_str(b)))
        }
        Constraint::Ne(LiteralValue::Bytes(b)) if len_ok => {
            Some(format!("string({x}) != {}", go_bytes_str(b)))
        }
        Constraint::Eq(v) => literal_fits(v, p)
            .then(|| go_literal(v))
            .flatten()
            .map(|l| format!("{x} == {l}")),
        Constraint::Ne(v) => literal_fits(v, p)
            .then(|| go_literal(v))
            .flatten()
            .map(|l| format!("{x} != {l}")),
        // `.bits` (dgtlrift/cddlc#107): no bit outside the mask is set.
        Constraint::Bits(bits) if is_uint => Some(format!(
            "{x}&^{:#x} == 0",
            cddlc_codegen::bits_mask_u64(bits)
        )),
        Constraint::Bits(bits) if matches!(p, Primitive::Bstr) => {
            let m = cddlc_codegen::bits_mask_bytes(bits);
            Some(format!("maskFits({x}, {})", go_bytes_lit(&m)))
        }
        // `.regexp` (dgtlrift/cddlc#351): the pattern compiled with the
        // package, for each pattern `cddlc validate`'s engine can table.
        Constraint::Regexp {
            pattern,
            hook: None,
        } if matches!(p, Primitive::Tstr) => cddlc_codegen::RegexpDfa::new(pattern)
            .map(|_| format!("{}.MatchString({x})", cddlc_codegen::regexp_name(pattern))),
        _ => None,
    }
}

fn is_float(p: &Primitive) -> bool {
    matches!(
        p,
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float
    )
}

/// Whether a literal can be compared with a Go value of primitive `p`.
fn literal_fits(v: &LiteralValue, p: &Primitive) -> bool {
    match v {
        LiteralValue::Bool(_) => matches!(p, Primitive::Bool),
        LiteralValue::Text(_) => matches!(p, Primitive::Tstr),
        LiteralValue::Uint(n) => {
            matches!(p, Primitive::Uint)
                || is_float(p)
                || (matches!(p, Primitive::Int) && *n <= i64::MAX as u64)
        }
        LiteralValue::Int(n) => {
            matches!(p, Primitive::Int) || is_float(p) || (matches!(p, Primitive::Uint) && *n >= 0)
        }
        LiteralValue::Float(_) => is_float(p),
        LiteralValue::Bytes(_) | LiteralValue::Null => false,
    }
}

/// "value must be >= 0 and <= 100": the bounds a range check enforces.
fn bounds_description<T: std::fmt::Display>(
    what: &str,
    min: Option<T>,
    max: Option<T>,
    inclusive: bool,
) -> String {
    let le = if inclusive { "<=" } else { "<" };
    match (min, max) {
        (Some(lo), Some(hi)) => format!("{what} must be >= {lo} and {le} {hi}"),
        (Some(lo), None) => format!("{what} must be >= {lo}"),
        (None, Some(hi)) => format!("{what} must be {le} {hi}"),
        (None, None) => format!("{what} out of range"),
    }
}

fn describe(c: &Constraint) -> String {
    match c {
        Constraint::SizeExact(n) => format!("length must be {n}"),
        Constraint::SizeRange { min, max } => bounds_description("length", *min, *max, true),
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } => bounds_description("value", *min, *max, *inclusive),
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } => bounds_description("value", *min, *max, *inclusive),
        Constraint::ValueRangeF64 {
            min,
            max,
            min_inclusive,
            max_inclusive,
        } => cddlc_codegen::float_bounds_description(
            "value",
            *min,
            *max,
            *min_inclusive,
            *max_inclusive,
        ),
        Constraint::Eq(v) => format!("must equal {}", literal_text(v)),
        Constraint::Ne(v) => format!("must not equal {}", literal_text(v)),
        Constraint::Regexp { pattern, .. } => format!("must match {pattern}"),
        _ => "constraint violated".into(),
    }
}

fn literal_text(v: &LiteralValue) -> String {
    match v {
        LiteralValue::Text(s) => format!("{s_lit}", s_lit = q_lit(&s)),
        LiteralValue::Bytes(b) => format!(
            "h'{}'",
            b.iter().map(|x| format!("{x:02x}")).collect::<String>()
        ),
        LiteralValue::Null => "nil".into(),
        other => go_literal(other).unwrap_or_default(),
    }
}

/// `if !(check) { return error }` for each constraint that applies to `x`.
fn emit_checks(
    w: &mut IndentWriter,
    ty: &TypeRef,
    constraints: &[Constraint],
    x: &str,
    at: &str,
) -> bool {
    let Some(p) = base_primitive(ty) else {
        return false;
    };
    let mut any = false;
    for c in constraints {
        if let Some(check) = go_check(c, p, x) {
            any = true;
            w.line(&format!("if !({check}) {{"));
            w.line(&format!(
                "    return within({at}, constraintErr(diagValue({x}), {}))",
                go_str(&describe(c))
            ));
            w.line("}");
        }
    }
    any
}

fn has_checks(ty: &TypeRef, constraints: &[Constraint]) -> bool {
    base_primitive(ty).is_some_and(|p| constraints.iter().any(|c| go_check(c, p, "x").is_some()))
}

// ── Struct ────────────────────────────────────────────────────────────────────

fn struct_fields<'a>(s: &'a StructDef, opts: &CodegenOptions) -> Vec<&'a cddlc_ir::FieldDef> {
    let mut fs: Vec<_> = s.fields.iter().collect();
    if opts.dcbor {
        fs.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
    }
    fs
}

/// The names a map with several computed members gets for walking its other
/// entries in wire order (dgtlrift/cddlc#136): the entry type, the
/// member-and-key type, the order field and the method; each with a `Cddlc`
/// prefix if the schema takes it.
struct WireOrderNames {
    entry: String,
    key: String,
    field: String,
    method: String,
}

fn wire_order_names(s: &StructDef, module: &IrModule) -> WireOrderNames {
    let base = go_type_name(&s.name);
    let type_taken = |n: &str| module.types.keys().any(|t| go_type_name(t) == n);
    let field_taken = |n: &str| {
        s.fields
            .iter()
            .map(|f| go_field_name(&f.name))
            .chain(
                s.rest
                    .iter()
                    .chain(&s.more_rests)
                    .map(|r| go_field_name(&r.name)),
            )
            .any(|f| f == n)
    };
    let free = |n: String, taken: bool| if taken { format!("Cddlc{n}") } else { n };
    let entry = format!("{base}Other");
    let key = format!("{base}OtherKey");
    WireOrderNames {
        entry: free(entry.clone(), type_taken(&entry)),
        key: free(key.clone(), type_taken(&key)),
        field: free("OtherOrder".into(), field_taken("OtherOrder")),
        method: free("Others".into(), field_taken("Others")),
    }
}

/// A map with several computed members' types and method for walking its
/// other entries in wire order, with the member each went to (dgtlrift/cddlc#136).
fn emit_wire_order(w: &mut IndentWriter, s: &StructDef, n: &WireOrderNames) {
    let name = go_type_name(&s.name);
    let (entry, key, field, method) = (&n.entry, &n.key, &n.field, &n.method);
    w.blank();
    w.line(&format!(
        "// {entry} is an other entry of {name}: the computed member it went to (its"
    ));
    w.line("// field's name), its key and its value.");
    w.line(&format!("type {entry} struct {{"));
    w.line("    Member string");
    w.line("    Key    any");
    w.line("    Value  any");
    w.line("}");
    w.blank();
    w.line(&format!(
        "// {key} is a computed member of {name} (its field's name) and the key of an"
    ));
    w.line("// entry it took.");
    w.line(&format!("type {key} struct {{"));
    w.line("    Member string");
    w.line("    Key    any");
    w.line("}");
    w.blank();
    w.line(&format!(
        "// {method} returns the other entries in the order they were decoded, with the"
    ));
    w.line("// computed member each went to; then those added since, each member's in turn,");
    w.line("// in the order they are written.");
    w.line(&format!("func (v {name}) {method}() []{entry} {{"));
    w.indent();
    w.line(&format!("var out []{entry}"));
    w.line(&format!("seen := map[{key}]bool{{}}"));
    w.line(&format!("for _, o := range v.{field} {{"));
    w.indent();
    w.line("if seen[o] {");
    w.line("    continue");
    w.line("}");
    w.line("switch o.Member {");
    for r in s.rest.iter().chain(&s.more_rests) {
        let f = go_field_name(&r.name);
        w.line(&format!("case {}:", go_str(&f)));
        w.indent();
        w.line(&format!("if k, ok := o.Key.({}); ok {{", rest_key_go(r)));
        w.indent();
        w.line(&format!("if x, ok := v.{f}[k]; ok {{"));
        w.line("    seen[o] = true");
        w.line(&format!("    out = append(out, {entry}{{o.Member, k, x}})"));
        w.line("}");
        w.dedent();
        w.line("}");
        w.dedent();
    }
    w.line("}");
    w.dedent();
    w.line("}");
    for r in s.rest.iter().chain(&s.more_rests) {
        let f = go_field_name(&r.name);
        let order = if text_rest(r) {
            "sortedKeys"
        } else {
            "encodedKeyOrder"
        };
        w.line(&format!("for _, k := range {order}(v.{f}) {{"));
        w.indent();
        w.line(&format!("if !seen[{key}{{{}, k}}] {{", go_str(&f)));
        w.line(&format!(
            "    out = append(out, {entry}{{{}, k, v.{f}[k]}})",
            go_str(&f)
        ));
        w.line("}");
        w.dedent();
        w.line("}");
    }
    w.line("return out");
    w.dedent();
    w.line("}");
}

fn emit_struct(w: &mut IndentWriter, s: &StructDef, module: &IrModule, opts: &CodegenOptions) {
    let name = go_type_name(&s.name);
    cddlc_codegen::emit_doc_lines(w, s.doc.as_deref(), cddlc_codegen::DocStyle::Line("//"));
    if s.deprecated {
        w.line("//");
        w.line("// Deprecated: marked deprecated in the schema.");
    }
    w.line(&format!("type {name} struct {{"));
    w.indent();
    let mut fields: Vec<_> = s
        .fields
        .iter()
        .map(|f| {
            // A required member that holds this type again is a pointer
            // (dgtlrift/cddlc#221).
            let ty = if is_ptr(&s.name, &f.name) {
                format!("*{}", go_type(&f.ty))
            } else {
                go_field_type(&f.ty, &f.occurrence)
            };
            (f.doc.as_deref(), go_field_name(&f.name), ty)
        })
        .collect();
    // The map's other entries (dgtlrift/cddlc#82): each computed member's
    // (dgtlrift/cddlc#136).
    for r in s.rest.iter().chain(&s.more_rests) {
        fields.push((
            Some("The map's other entries."),
            go_field_name(&r.name),
            format!("map[{}]{}", rest_key_go(r), go_type(&r.val_ty)),
        ));
    }
    let wire = (!s.more_rests.is_empty()).then(|| wire_order_names(s, module));
    if let Some(n) = &wire {
        fields.push((
            Some(
                "The order the other entries were decoded in; see the method below.\n\
                 reflect.DeepEqual sees it: clear it to compare a decoded value with\n\
                 one built in code.",
            ),
            n.field.clone(),
            format!("[]{}", n.key),
        ));
    }
    emit_fields(w, &fields);
    w.dedent();
    w.line("}");
    w.blank();

    // Validate
    w.line("// Validate checks the CDDL constraints of every member.");
    w.line(&format!("func (v {name}) Validate() error {{"));
    w.indent();
    // A required pointer member must point at a value (dgtlrift/cddlc#221).
    for f in s.fields.iter().filter(|f| is_ptr(&s.name, &f.name)) {
        w.line(&format!("if v.{} == nil {{", go_field_name(&f.name)));
        w.line(&format!(
            "    return fmt.Errorf(\"%s: missing\", {})",
            go_str(&format!("{name}.{}", f.name))
        ));
        w.line("}");
    }
    for f in &s.fields {
        if !has_checks(&f.ty, &f.constraints) || is_repeated(&f.occurrence) {
            continue;
        }
        let field = format!("v.{}", go_field_name(&f.name));
        let at = member_step(s, f);
        if matches!(f.occurrence, Occurrence::Optional) {
            w.line(&format!("if {field} != nil {{"));
            w.indent();
            emit_checks(w, &f.ty, &f.constraints, &format!("*{field}"), &at);
            w.dedent();
            w.line("}");
        } else {
            emit_checks(w, &f.ty, &f.constraints, &field, &at);
        }
    }
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();

    if s.encoding == cddlc_ir::StructEncoding::Array {
        emit_record_marshal(w, s, &name, opts);
        emit_encode_decode(w, &name, opts);
        return;
    }

    // Marshal
    w.line(&format!(
        "// {} writes v as a {} map, members in schema order.",
        marshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v {name}) {}() ([]byte, error) {{",
        marshal_name(opts)
    ));
    w.indent();
    w.line("if err := v.Validate(); err != nil {");
    w.line("    return nil, err");
    w.line("}");
    w.line("var e mapEncoder");
    for f in struct_fields(s, opts) {
        let field = format!("v.{}", go_field_name(&f.name));
        let key = go_key(&f.key, opts);
        match &f.occurrence {
            Occurrence::Optional => {
                w.line(&format!("if {field} != nil {{"));
                w.line(&format!(
                    "    e.put({key})({})",
                    enc_expr(&f.ty, &format!("*{field}"))
                ));
                w.line("}");
            }
            o if is_repeated(o) => w.line(&format!("e.put({key})({})", enc_each(&f.ty, &field))),
            _ => w.line(&format!(
                "e.put({key})({})",
                enc_expr(&f.ty, &req_value(&s.name, f, &field))
            )),
        }
    }
    // The other entries after the named members, in key order; each computed
    // member's in turn (dgtlrift/cddlc#136).
    for r in s.rest.iter().chain(&s.more_rests) {
        let field = format!("v.{}", go_field_name(&r.name));
        // The other entries have text keys: only text named keys can clash.
        let named: Vec<String> = s
            .fields
            .iter()
            .filter_map(|f| match &f.key {
                FieldKey::Text(t) => Some(go_str(t)),
                _ => None,
            })
            .collect();
        // Typed keys go in the order of their encodings (dgtlrift/cddlc#136).
        let order = if text_rest(r) {
            "sortedKeys"
        } else {
            "encodedKeyOrder"
        };
        w.line(&format!("for _, k := range {order}({field}) {{"));
        w.indent();
        if !named.is_empty() && text_rest(r) {
            w.line("switch k {");
            w.line(&format!("case {}:", named.join(", ")));
            w.line(&format!(
                "    return nil, fmt.Errorf(\"%s: other entry %q is a named member's key\", {}, k)",
                go_str(&name)
            ));
            w.line("}");
        }
        w.line(&format!(
            "e.put(k)({})",
            enc_expr(&r.val_ty, &format!("{field}[k]"))
        ));
        w.dedent();
        w.line("}");
    }
    let tag = if opts.is_json() { None } else { s.tagged };
    return_encoded(w, tag, "e.finish()");
    w.dedent();
    w.line("}");
    w.blank();

    // Unmarshal
    w.line(&format!(
        "// {} reads v from a {} map, checking each member's type and constraints.",
        unmarshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v *{name}) {}(data []byte) error {{",
        unmarshal_name(opts)
    ));
    w.indent();
    untag_input(w, tag, &name);
    w.line(&format!("m, err := decodeMap(r, {})", go_str(&name)));
    w.line("if err != nil {");
    w.line("    return err");
    w.line("}");
    // A map has only the members its schema gives it (RFC 8610 §3.5;
    // dgtlrift/cddlc#102), unless it has other entries.
    if s.rest.is_none() {
        let named: Vec<String> = s.fields.iter().map(|f| go_key(&f.key, opts)).collect();
        w.line("for k, kr := range m {");
        w.indent();
        if !named.is_empty() {
            w.line("switch k {");
            w.line(&format!("case {}:", named.join(", ")));
            w.line("    continue");
            w.line("}");
        }
        w.line(&format!(
            "return &DecodeError{{Path: \"$\" + pathSeg(k), Expected: {}, Found: diag(kr)}}",
            go_str(&format!("no other members ({name})"))
        ));
        w.dedent();
        w.line("}");
    }
    w.line(&format!("var out {name}"));
    for f in &s.fields {
        let field = format!("out.{}", go_field_name(&f.name));
        let key = go_key(&f.key, opts);
        let key_text = go_str(&cddlc_codegen::field_key_json(&f.key));
        let at = member_step(s, f);
        match &f.occurrence {
            Occurrence::Optional => {
                let is_null = matches!(
                    base_primitive(&f.ty),
                    Some(Primitive::Null | Primitive::Undefined)
                );
                // A present `nil` member is null; for any other type null means absent.
                if is_null {
                    w.line(&format!("if r, ok := m[{key}]; ok {{"));
                } else {
                    w.line(&format!("if r, ok := m[{key}]; ok && !isNull(r) {{"));
                }
                w.indent();
                w.line(&format!("var x {}", go_type(&f.ty)));
                emit_decode(w, &f.ty, "r", "x", &at);
                w.line(&format!("{field} = &x"));
                w.dedent();
                w.line("}");
            }
            o if is_repeated(o) => {
                w.line(&format!("if r, ok := m[{key}]; ok {{"));
                w.indent();
                w.line(&format!("items, err := decodeArray(r, {})", go_str(&at)));
                w.line("if err != nil {");
                w.line("    return err");
                w.line("}");
                w.line(&format!(
                    "{field} = make([]{}, 0, len(items))",
                    go_type(&f.ty)
                ));
                w.line("for _, r := range items {");
                w.indent();
                w.line(&format!("var x {}", go_type(&f.ty)));
                emit_decode(w, &f.ty, "r", "x", &at);
                w.line(&format!("{field} = append({field}, x)"));
                w.dedent();
                w.line("}");
                w.dedent();
                w.line("}");
            }
            _ => {
                w.line("{");
                w.indent();
                w.line(&format!("r, ok := m[{key}]"));
                w.line("if !ok {");
                w.line(&format!(
                    "    return &DecodeError{{Path: \"$\", Expected: {}, Found: diag(whole)}}",
                    go_str(&format!(
                        "member '{}' ({name})",
                        cddlc_codegen::field_key_json(&f.key)
                    ))
                ));
                let _ = &key_text;
                w.line("}");
                emit_decode_member(w, &s.name, f, "r", &field, &at);
                w.dedent();
                w.line("}");
            }
        }
    }
    if let Some(n) = &wire {
        emit_routed_rests(w, s, &name, n, opts);
    } else if let Some(r) = &s.rest {
        let field = format!("out.{}", go_field_name(&r.name));
        let named: Vec<String> = s.fields.iter().map(|f| go_key(&f.key, opts)).collect();
        w.line("for k, r := range m {");
        w.indent();
        if !named.is_empty() {
            w.line("switch k {");
            w.line(&format!("case {}:", named.join(", ")));
            w.line("    continue");
            w.line("}");
        }
        w.line(&format!("var x {}", go_type(&r.val_ty)));
        emit_decode(w, &r.val_ty, "r", "x", "pathSeg(k)");
        w.line(&format!("if {field} == nil {{"));
        w.line(&format!(
            "    {field} = map[{}]{}{{}}",
            rest_key_go(r),
            go_type(&r.val_ty)
        ));
        w.line("}");
        if text_rest(r) {
            w.line(&format!("ks, err := keyText(k, {})", go_str(&name)));
            w.line("if err != nil {");
            w.line("    return err");
            w.line("}");
            w.line(&format!("{field}[ks] = x"));
        } else {
            // A typed key: written again as CBOR, and read as its type
            // (dgtlrift/cddlc#136).
            w.line("kr, err := marshal(k)");
            w.line("if err != nil {");
            w.line("    return err");
            w.line("}");
            w.line(&format!("var kx {}", rest_key_go(r)));
            // A key of another type is a member the type doesn't have, as a
            // struct's unknown member is (dgtlrift/cddlc#318).
            w.line("if err := func() error {");
            w.indent();
            emit_decode(w, &r.key_ty, "kr", "kx", "\"\"");
            w.line("return nil");
            w.dedent();
            w.line("}(); err != nil {");
            w.line(&format!(
                "    return &DecodeError{{Path: \"$\" + pathSeg(k), Expected: \"no other members ({name})\", Found: diag(r)}}"
            ));
            w.line("}");
            w.line(&format!("{field}[kx] = x"));
        }
        w.dedent();
        w.line("}");
    }
    w.line("if err := out.Validate(); err != nil {");
    w.line("    return err");
    w.line("}");
    w.line("*v = out");
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();
    emit_encode_decode(w, &name, opts);
    if let Some(n) = &wire {
        emit_wire_order(w, s, n);
    }
}

/// Reads the other entries of a map with several members with computed keys
/// (dgtlrift/cddlc#136). In wire order, an entry no named member takes goes to
/// the first of them, in schema order, whose key type it matches and that has
/// room for it; then each must have its fewest entries.
fn emit_routed_rests(
    w: &mut IndentWriter,
    s: &StructDef,
    name: &str,
    wire: &WireOrderNames,
    opts: &CodegenOptions,
) {
    let named: Vec<String> = s.fields.iter().map(|f| go_key(&f.key, opts)).collect();
    w.line("keys, err := mapKeyOrder(r)");
    w.line("if err != nil {");
    w.line("    return err");
    w.line("}");
    w.line("for _, k := range keys {");
    w.indent();
    if !named.is_empty() {
        w.line("switch k {");
        w.line(&format!("case {}:", named.join(", ")));
        w.line("    continue");
        w.line("}");
    }
    w.line("r := m[k]");
    w.line("kr, err := marshal(k)");
    w.line("if err != nil {");
    w.line("    return err");
    w.line("}");
    for r in s.rest.iter().chain(&s.more_rests) {
        let field = format!("out.{}", go_field_name(&r.name));
        // A key that breaks the key's `.regexp` or `.size` goes on to the next
        // member (dgtlrift/cddlc#136).
        let key_ok: String = r
            .key_constraints
            .iter()
            .filter_map(|c| go_check(c, &Primitive::Tstr, "kx"))
            .map(|c| format!(" && {c}"))
            .collect();
        // A member with a most entries takes one only while it has room.
        let max = cddlc_ir::member_bounds(&r.occurrence).1;
        if let Some(max) = max {
            w.line(&format!("if len({field}) < {max} {{"));
        } else {
            w.line("{");
        }
        w.indent();
        w.line(&format!("var kx {}", rest_key_go(r)));
        w.line("if func() error {");
        w.indent();
        emit_decode(w, &r.key_ty, "kr", "kx", "\"\"");
        w.line("return nil");
        w.dedent();
        w.line(&format!("}}() == nil{key_ok} {{"));
        w.indent();
        w.line(&format!("var x {}", go_type(&r.val_ty)));
        emit_decode(w, &r.val_ty, "r", "x", "pathSeg(k)");
        w.line(&format!("if {field} == nil {{"));
        w.line(&format!(
            "    {field} = map[{}]{}{{}}",
            rest_key_go(r),
            go_type(&r.val_ty)
        ));
        w.line("}");
        w.line(&format!("{field}[kx] = x"));
        w.line(&format!(
            "out.{} = append(out.{}, {}{{{}, kx}})",
            wire.field,
            wire.field,
            wire.key,
            go_str(&go_field_name(&r.name))
        ));
        w.line("continue");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    }
    w.line(&format!(
        "return &DecodeError{{Path: \"$\" + pathSeg(k), Expected: {}, Found: diag(r)}}",
        go_str(&format!("no other members ({name})"))
    ));
    w.dedent();
    w.line("}");
    for r in s.rest.iter().chain(&s.more_rests) {
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if min > 0 {
            w.line(&format!(
                "if len(out.{}) < {min} {{",
                go_field_name(&r.name)
            ));
            w.line(&format!(
                "    return &DecodeError{{Path: \"$\", Expected: {}, Found: diag(whole)}}",
                go_str(&format!("at least {min} entries for '{}' ({name})", r.name))
            ));
            w.line("}");
        }
    }
}

/// A record's marshal / unmarshal methods (RFC 8610 §3.4): an array of the
/// members' values, in order. Optional members come last: those present are
/// written up to the first absent one, and one set after an absent one is an error.
fn emit_record_marshal(w: &mut IndentWriter, s: &StructDef, name: &str, opts: &CodegenOptions) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_marshal_matched(w, s, name, opts);
        return;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        emit_record_marshal_repeated(w, s, ri, name, opts);
        return;
    }
    w.line(&format!(
        "// {} writes v as a {} array, members in order.",
        marshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v {name}) {}() ([]byte, error) {{",
        marshal_name(opts)
    ));
    w.indent();
    w.line("if err := v.Validate(); err != nil {");
    w.line("    return nil, err");
    w.line("}");
    w.line("var e mapEncoder");
    let mut gap = false;
    for f in &s.fields {
        let field = format!("v.{}", go_field_name(&f.name));
        let key = go_str(&f.name);
        if f.occurrence.is_required() {
            w.line(&format!(
                "e.put({key})({})",
                enc_expr(&f.ty, &req_value(&s.name, f, &field))
            ));
        } else {
            if !gap {
                w.line("gap := false");
                gap = true;
            }
            w.line(&format!("if {field} != nil {{"));
            w.indent();
            w.line("if gap {");
            w.line(&format!(
                "    return nil, fmt.Errorf(\"%s: set, but an optional member before it isn't\", {})",
                go_str(&format!("{name}.{}", f.name))
            ));
            w.line("}");
            w.line(&format!(
                "e.put({key})({})",
                enc_expr(&f.ty, &format!("*{field}"))
            ));
            w.dedent();
            w.line("} else {");
            w.line("    gap = true");
            w.line("}");
        }
    }
    if gap {
        w.line("_ = gap");
    }
    let tag = if opts.is_json() { None } else { s.tagged };
    return_encoded(w, tag, "e.finishArray()");
    w.dedent();
    w.line("}");
    w.blank();

    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    let want = if required == s.fields.len() {
        required.to_string()
    } else {
        format!("{required} to {}", s.fields.len())
    };
    w.line(&format!(
        "// {} reads v from a {} array, checking each member's type and constraints.",
        unmarshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v *{name}) {}(data []byte) error {{",
        unmarshal_name(opts)
    ));
    w.indent();
    untag_input(w, tag, name);
    w.line(&format!("items, err := decodeArray(r, {})", go_str(name)));
    w.line("if err != nil {");
    w.line("    return err");
    w.line("}");
    w.line(&format!(
        "if len(items) < {required} || len(items) > {} {{",
        s.fields.len()
    ));
    w.line(&format!(
        "    return &DecodeError{{Path: \"$\", Expected: {}, Found: diag(r)}}",
        go_str(&format!("{want} items ({name})"))
    ));
    w.line("}");
    w.line(&format!("var out {name}"));
    // One optional member before required ones: present when the array holds
    // every member; those after it move down one when it's absent
    // (dgtlrift/cddlc#134).
    let before = cddlc_codegen::record_optionals_before(s);
    if before.is_some() {
        // How far back a member sits when absent optional members come before it.
        w.line("shift := func(x int) int {");
        w.line("    if len(items) >= x {");
        w.line("        return 0");
        w.line("    }");
        w.line("    return x - len(items)");
        w.line("}");
    }
    for (i, f) in s.fields.iter().enumerate() {
        let field = format!("out.{}", go_field_name(&f.name));
        let item = match &before {
            Some(b) if b[i] > 0 => format!("items[{i}-shift({})]", required + b[i]),
            _ => format!("items[{i}]"),
        };
        // Its index in the array, which optional members before it shift.
        let index = &item["items[".len()..item.len() - 1];
        let at = format!("fmt.Sprintf(\"[%d]\", {index})");
        if f.occurrence.is_required() {
            emit_decode_member(w, &s.name, f, &item, &field, &at);
        } else {
            if let Some(b) = &before {
                w.line(&format!("if len(items) > {} {{", required + b[i]));
            } else {
                w.line(&format!("if len(items) > {i} {{"));
            }
            w.indent();
            w.line(&format!("var x {}", go_type(&f.ty)));
            emit_decode(w, &f.ty, &item, "x", &at);
            w.line(&format!("{field} = &x"));
            w.dedent();
            w.line("}");
        }
    }
    w.line("if err := out.Validate(); err != nil {");
    w.line("    return err");
    w.line("}");
    w.line("*v = out");
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();
}

/// Returns an error unless a repeated member's item count, `n`, is within its
/// bounds (dgtlrift/cddlc#134); `ret` is what the function returns with it.
fn emit_go_repeat_check(
    w: &mut IndentWriter,
    name: &str,
    f: &cddlc_ir::FieldDef,
    n: &str,
    ret: &str,
) {
    let _ = name;
    emit_go_count_check(w, &f.occurrence, n, &f.name, "items of", ret);
}

/// Returns an error unless `n` items or entries are within `occ`'s bounds: a
/// repeated member's, or an array's or a map's (`{ + tstr => tstr }`,
/// dgtlrift/cddlc#505).
fn emit_go_count_check(
    w: &mut IndentWriter,
    occ: &Occurrence,
    n: &str,
    name: &str,
    of: &str,
    ret: &str,
) {
    let (min, max) = cddlc_codegen::repeat_bounds(occ);
    let what = go_str(name);
    if min > 0 {
        w.line(&format!("if {n} < {min} {{"));
        w.line(&format!(
            "    return {ret}&DecodeError{{Path: \"$\", Expected: \"at least {min} {of} \" + {what}, Found: fmt.Sprintf(\"%d\", {n}), Constraint: true}}"
        ));
        w.line("}");
    }
    if let Some(max) = max {
        w.line(&format!("if {n} > {max} {{"));
        w.line(&format!(
            "    return {ret}&DecodeError{{Path: \"$\", Expected: \"at most {max} {of} \" + {what}, Found: fmt.Sprintf(\"%d\", {n}), Constraint: true}}"
        ));
        w.line("}");
    }
}

/// A record with a repeated member (`[primary, * extension, payload]`): the
/// member's items go inline, and the array's length says how many there are
/// (dgtlrift/cddlc#134).
fn emit_record_marshal_repeated(
    w: &mut IndentWriter,
    s: &StructDef,
    ri: usize,
    name: &str,
    opts: &CodegenOptions,
) {
    let rf = &s.fields[ri];
    let fixed = s.fields.len() - 1;
    w.line(&format!(
        "// {} writes v as a {} array, members in order.",
        marshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v {name}) {}() ([]byte, error) {{",
        marshal_name(opts)
    ));
    w.indent();
    w.line("if err := v.Validate(); err != nil {");
    w.line("    return nil, err");
    w.line("}");
    emit_go_repeat_check(
        w,
        name,
        rf,
        &format!("len(v.{})", go_field_name(&rf.name)),
        "nil, ",
    );
    w.line("var e mapEncoder");
    for f in &s.fields {
        let field = format!("v.{}", go_field_name(&f.name));
        let key = go_str(&f.name);
        if f.occurrence.is_repeated() {
            w.line(&format!("for _, x := range {field} {{"));
            w.line(&format!("    e.put({key})({})", enc_expr(&f.ty, "x")));
            w.line("}");
        } else {
            w.line(&format!(
                "e.put({key})({})",
                enc_expr(&f.ty, &req_value(&s.name, f, &field))
            ));
        }
    }
    let tag = if opts.is_json() { None } else { s.tagged };
    return_encoded(w, tag, "e.finishArray()");
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "// {} reads v from a {} array, checking each member's type and constraints.",
        unmarshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v *{name}) {}(data []byte) error {{",
        unmarshal_name(opts)
    ));
    w.indent();
    untag_input(w, tag, name);
    w.line(&format!("items, err := decodeArray(r, {})", go_str(name)));
    w.line("if err != nil {");
    w.line("    return err");
    w.line("}");
    w.line(&format!("if len(items) < {fixed} {{"));
    w.line(&format!(
        "    return &DecodeError{{Path: \"$\", Expected: {}, Found: diag(r)}}",
        go_str(&format!("at least {fixed} items ({name})"))
    ));
    w.line("}");
    w.line(&format!("reps := len(items) - {fixed}"));
    emit_go_repeat_check(w, name, rf, "reps", "");
    w.line(&format!("var out {name}"));
    for (i, f) in s.fields.iter().enumerate() {
        let field = format!("out.{}", go_field_name(&f.name));
        if f.occurrence.is_repeated() {
            w.line(&format!("{field} = make([]{}, 0, reps)", go_type(&f.ty)));
            w.line("for k := 0; k < reps; k++ {");
            w.indent();
            w.line(&format!("var x {}", go_type(&f.ty)));
            emit_decode(
                w,
                &f.ty,
                &format!("items[{i}+k]"),
                "x",
                &format!("fmt.Sprintf(\"[%d]\", {i}+k)"),
            );
            w.line(&format!("{field} = append({field}, x)"));
            w.dedent();
            w.line("}");
        } else {
            let item = if i < ri {
                format!("items[{i}]")
            } else {
                format!("items[{}+reps]", i - 1)
            };
            // Its index in the array, past the repeated member's items.
            let at = format!(
                "fmt.Sprintf(\"[%d]\", {})",
                &item["items[".len()..item.len() - 1]
            );
            emit_decode_member(w, &s.name, f, &item, &field, &at);
        }
    }
    w.line("if err := out.Validate(); err != nil {");
    w.line("    return err");
    w.line("}");
    w.line("*v = out");
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();
}

/// A record matched by type (dgtlrift/cddlc#134): the members' items in
/// order, each repeated member's inline; read with `matchRecord`, an item
/// fitting a member when it decodes as the member's type and meets its
/// controls.
fn emit_record_marshal_matched(
    w: &mut IndentWriter,
    s: &StructDef,
    name: &str,
    opts: &CodegenOptions,
) {
    w.line(&format!(
        "// {} writes v as a {} array, members in order.",
        marshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v {name}) {}() ([]byte, error) {{",
        marshal_name(opts)
    ));
    w.indent();
    w.line("if err := v.Validate(); err != nil {");
    w.line("    return nil, err");
    w.line("}");
    for f in s.fields.iter().filter(|f| is_repeated(&f.occurrence)) {
        emit_go_repeat_check(
            w,
            name,
            f,
            &format!("len(v.{})", go_field_name(&f.name)),
            "nil, ",
        );
    }
    w.line("var e mapEncoder");
    for f in &s.fields {
        let field = format!("v.{}", go_field_name(&f.name));
        let key = go_str(&f.name);
        if is_repeated(&f.occurrence) {
            w.line(&format!("for _, x := range {field} {{"));
            w.line(&format!("    e.put({key})({})", enc_expr(&f.ty, "x")));
            w.line("}");
        } else if f.occurrence.is_required() {
            w.line(&format!(
                "e.put({key})({})",
                enc_expr(&f.ty, &req_value(&s.name, f, &field))
            ));
        } else {
            w.line(&format!("if {field} != nil {{"));
            w.line(&format!(
                "    e.put({key})({})",
                enc_expr(&f.ty, &format!("*{field}"))
            ));
            w.line("}");
        }
    }
    let tag = if opts.is_json() { None } else { s.tagged };
    return_encoded(w, tag, "e.finishArray()");
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "// {} reads v from a {} array, checking each member's type and constraints.",
        unmarshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v *{name}) {}(data []byte) error {{",
        unmarshal_name(opts)
    ));
    w.indent();
    untag_input(w, tag, name);
    w.line(&format!("items, err := decodeArray(r, {})", go_str(name)));
    w.line("if err != nil {");
    w.line("    return err");
    w.line("}");
    // Whether item i decodes as member m's type and meets its controls.
    w.line("fit := func(m, i int) bool {");
    w.indent();
    w.line("return func() error {");
    w.indent();
    w.line("switch m {");
    for (k, f) in s.fields.iter().enumerate() {
        w.line(&format!("case {k}:"));
        w.indent();
        w.line(&format!("var x {}", go_type(&f.ty)));
        emit_decode(w, &f.ty, "items[i]", "x", "\"\"");
        emit_checks(w, &f.ty, &f.constraints, "x", "\"\"");
        w.line("_ = x");
        w.dedent();
    }
    w.line("}");
    w.line("return nil");
    w.dedent();
    w.line("}() == nil");
    w.dedent();
    w.line("}");
    let bounds: Vec<String> = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|(min, max)| format!("{{{min}, {}}}", max.map_or(-1, |x| x as i64)))
        .collect();
    w.line(&format!(
        "counts, stuck := matchRecord([][2]int{{{}}}, len(items), fit)",
        bounds.join(", ")
    ));
    w.line("if counts == nil {");
    w.indent();
    let need: u64 = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|b| b.0)
        .sum();
    w.line("if stuck >= len(items) {");
    w.line(&format!(
        "    return &DecodeError{{Path: \"$\", Expected: {}, Found: diag(r)}}",
        go_str(&format!("at least {need} items ({name})"))
    ));
    w.line("}");
    w.line(&format!(
        "return &DecodeError{{Path: fmt.Sprintf(\"$[%d]\", stuck), Expected: {}, Found: diag(items[stuck])}}",
        go_str(&format!("an item a member of {name} takes"))
    ));
    w.dedent();
    w.line("}");
    w.line(&format!("var out {name}"));
    w.line("i := 0");
    for (k, f) in s.fields.iter().enumerate() {
        let field = format!("out.{}", go_field_name(&f.name));
        let at = "fmt.Sprintf(\"[%d]\", i)";
        if is_repeated(&f.occurrence) {
            w.line(&format!(
                "{field} = make([]{}, 0, counts[{k}])",
                go_type(&f.ty)
            ));
            w.line(&format!("for j := 0; j < counts[{k}]; j++ {{"));
            w.indent();
            w.line(&format!("var x {}", go_type(&f.ty)));
            emit_decode(w, &f.ty, "items[i]", "x", at);
            emit_checks(w, &f.ty, &f.constraints, "x", at);
            w.line(&format!("{field} = append({field}, x)"));
            w.line("i++");
            w.dedent();
            w.line("}");
        } else if f.occurrence.is_required() {
            emit_decode_member(w, &s.name, f, "items[i]", &field, at);
            w.line("i++");
        } else {
            w.line(&format!("if counts[{k}] == 1 {{"));
            w.indent();
            w.line(&format!("var x {}", go_type(&f.ty)));
            emit_decode(w, &f.ty, "items[i]", "x", at);
            w.line(&format!("{field} = &x"));
            w.line("i++");
            w.dedent();
            w.line("}");
        }
    }
    w.line("if err := out.Validate(); err != nil {");
    w.line("    return err");
    w.line("}");
    w.line("*v = out");
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();
}

// ── Enum ──────────────────────────────────────────────────────────────────────

/// The integer literal of an integer variant (the `2` in `1 / 2 / 3`).
pub fn int_literal(v: &EnumVariant) -> Option<i128> {
    match &v.ty {
        TypeRef::Primitive(Primitive::Uint | Primitive::Int) => {
            v.constraints.iter().find_map(|c| match c {
                Constraint::Eq(LiteralValue::Uint(n)) => Some(*n as i128),
                Constraint::Eq(LiteralValue::Int(n)) => Some(*n as i128),
                _ => None,
            })
        }
        _ => None,
    }
}

/// Whether a variant carries a value (not a text, nil or integer literal).
pub fn has_payload(v: &EnumVariant) -> bool {
    if int_literal(v).is_some() {
        return false;
    }
    match &v.ty {
        TypeRef::Primitive(Primitive::Tstr) => !v
            .constraints
            .iter()
            .any(|c| matches!(c, Constraint::Eq(LiteralValue::Text(_)))),
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined) => false,
        TypeRef::Primitive(_) | TypeRef::Named(_) => true,
        TypeRef::Tagged(..) | TypeRef::Choice(_) => false,
    }
}

/// The name of the struct field holding a variant's payload.
pub fn payload_field(v: &EnumVariant) -> String {
    let n = to_pascal_case(&v.name);
    if n == "Kind" {
        "KindValue".into()
    } else {
        n
    }
}

/// Whether a variant is `null` / `nil` (or `undefined`): CBOR / JSON null.
fn is_nil(v: &EnumVariant) -> bool {
    matches!(
        &v.ty,
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
    ) && !has_payload(v)
}

fn emit_enum(w: &mut IndentWriter, e: &EnumDef, opts: &CodegenOptions) {
    let name = go_type_name(&e.name);
    let kind_ty = format!("{name}Kind");
    let at = go_str(&name);

    cddlc_codegen::emit_doc_lines(w, e.doc.as_deref(), cddlc_codegen::DocStyle::Line("//"));
    if e.deprecated {
        w.line("//");
        w.line("// Deprecated: marked deprecated in the schema.");
    }
    w.line(&format!(
        "// {name} is one of its variants: Kind names which, and a valued variant's"
    ));
    w.line("// value is in the field named after it.");
    w.line(&format!("type {name} struct {{"));
    w.indent();
    let mut fields = vec![(None, "Kind".to_owned(), kind_ty.clone())];
    // A variant that holds this type again is a pointer (dgtlrift/cddlc#221).
    fields.extend(e.variants.iter().filter(|v| has_payload(v)).map(|v| {
        let ty = if is_ptr(&e.name, &v.name) {
            format!("*{}", go_type(&v.ty))
        } else {
            go_type(&v.ty)
        };
        (None, payload_field(v), ty)
    }));
    emit_fields(w, &fields);
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("// {kind_ty} names a variant of {name}."));
    w.line(&format!("type {kind_ty} int"));
    w.blank();
    w.line("const (");
    w.indent();
    for (i, v) in e.variants.iter().enumerate() {
        let c = go_kind_const(&e.name, &v.name);
        if i == 0 {
            w.line(&format!("{c} {kind_ty} = iota"));
        } else {
            w.line(&c);
        }
    }
    w.dedent();
    w.line(")");
    w.blank();

    for v in &e.variants {
        let vname = to_pascal_case(&v.name);
        let c = go_kind_const(&e.name, &v.name);
        if has_payload(v) {
            w.line(&format!(
                "// New{name}{vname} is the {vname} variant holding x."
            ));
            let x = if is_ptr(&e.name, &v.name) { "&x" } else { "x" };
            w.line(&format!(
                "func New{name}{vname}(x {}) {name} {{",
                go_type(&v.ty)
            ));
            w.indent();
            w.line(&format!(
                "return {name}{{Kind: {c}, {}: {x}}}",
                payload_field(v)
            ));
            w.dedent();
            w.line("}");
        } else {
            w.line(&format!("// New{name}{vname} is the {vname} variant."));
            w.line(&format!("func New{name}{vname}() {name} {{"));
            w.indent();
            w.line(&format!("return {name}{{Kind: {c}}}"));
            w.dedent();
            w.line("}");
        }
        w.blank();
    }

    let tag = if opts.is_json() { None } else { e.tagged };

    // Marshal
    w.line(&format!(
        "// {} writes the variant v.Kind names.",
        marshal_name(opts)
    ));
    w.line(&format!(
        "func (v {name}) {}() ([]byte, error) {{",
        marshal_name(opts)
    ));
    w.indent();
    w.line("switch v.Kind {");
    for v in &e.variants {
        w.line(&format!("case {}:", go_kind_const(&e.name, &v.name)));
        w.indent();
        let expr = if let Some(n) = int_literal(v) {
            if n < 0 {
                format!("marshal(int64({n}))")
            } else {
                format!("marshal(uint64({n}))")
            }
        } else if has_payload(v) && is_ptr(&e.name, &v.name) {
            // A pointer variant is written through it; nil is an error.
            w.line(&format!("if v.{} == nil {{", payload_field(v)));
            w.line(&format!(
                "    return nil, fmt.Errorf(\"%s: %s is nil\", {at}, {})",
                go_str(&v.name)
            ));
            w.line("}");
            enc_expr(&v.ty, &format!("*v.{}", payload_field(v)))
        } else if has_payload(v) {
            enc_expr(&v.ty, &format!("v.{}", payload_field(v)))
        } else if is_nil(v) {
            // `null` is CBOR / JSON null, not text (dgtlrift/cddlc#147).
            "marshal(nil)".to_owned()
        } else {
            // A text literal is written as its text.
            format!("marshal({})", go_str(&cddlc_codegen::enum_variant_text(v)))
        };
        return_encoded(w, tag, &expr);
        w.dedent();
    }
    w.line("}");
    w.line(&format!(
        "return nil, fmt.Errorf(\"%s: unknown kind %d\", {at}, v.Kind)"
    ));
    w.dedent();
    w.line("}");
    w.blank();

    // Unmarshal: literals first, then the variant whose type the value has.
    w.line(&format!(
        "// {} picks the variant from the value's type, matching literals first.",
        unmarshal_name(opts)
    ));
    w.line(&format!(
        "func (v *{name}) {}(data []byte) error {{",
        unmarshal_name(opts)
    ));
    w.indent();
    untag_input(w, tag, &name);
    let payload = |f: &dyn Fn(&Primitive) -> bool| {
        e.variants
            .iter()
            .find(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(p) if f(p)))
    };
    let set = |v: &EnumVariant, value: Option<&str>| match value {
        // A pointer variant holds the value's address (dgtlrift/cddlc#221).
        Some(x) if is_ptr(&e.name, &v.name) => format!(
            "*v = {name}{{Kind: {}, {}: &{x}}}",
            go_kind_const(&e.name, &v.name),
            payload_field(v)
        ),
        Some(x) => format!(
            "*v = {name}{{Kind: {}, {}: {x}}}",
            go_kind_const(&e.name, &v.name),
            payload_field(v)
        ),
        None => format!("*v = {name}{{Kind: {}}}", go_kind_const(&e.name, &v.name)),
    };
    let text_lits: Vec<&EnumVariant> = e
        .variants
        .iter()
        .filter(|v| !has_payload(v) && int_literal(v).is_none() && !is_nil(v))
        .collect();
    let nil = e.variants.iter().find(|v| is_nil(v));
    let tstr = payload(&|p| matches!(p, Primitive::Tstr));
    let uint = payload(&|p| matches!(p, Primitive::Uint));
    let int = payload(&|p| matches!(p, Primitive::Int));
    let float = payload(&|p| is_float(p));
    let boolean = payload(&|p| matches!(p, Primitive::Bool));
    let any_bytes = payload(&|p| matches!(p, Primitive::Bstr));
    // An `any` variant takes what the others don't (dgtlrift/cddlc#178).
    let any_item = payload(&|p| matches!(p, Primitive::Any));
    let bytes = any_bytes.filter(|_| !opts.is_json());
    // JSON writes bytes as base64url text: read them in the text branch, unless a
    // tstr variant takes any text (the two can't be told apart).
    let json_bytes = any_bytes.filter(|_| opts.is_json() && tstr.is_none());
    let pos_lits: Vec<(&EnumVariant, i128)> = e
        .variants
        .iter()
        .filter_map(|v| int_literal(v).map(|n| (v, n)))
        .filter(|(_, n)| *n >= 0)
        .collect();
    let neg_lits: Vec<(&EnumVariant, i128)> = e
        .variants
        .iter()
        .filter_map(|v| int_literal(v).map(|n| (v, n)))
        .filter(|(_, n)| *n < 0)
        .collect();

    // A named variant before the first one a case takes is tried first: an
    // earlier one that takes the item is the one it decodes as (RFC 9393's
    // `$role /= tag-creator ... /= int / text`: 1 is `tag-creator`,
    // dgtlrift/cddlc#444).
    let probe_before = |w: &mut IndentWriter, takes: &dyn Fn(&EnumVariant) -> bool| {
        for v in e
            .variants
            .iter()
            .take_while(|v| !takes(v))
            .filter(|v| has_payload(v) && matches!(&v.ty, TypeRef::Named(_)))
        {
            w.line("{");
            w.indent();
            w.line(&format!("var x {}", go_type(&v.ty)));
            w.line("if unmarshal(r, &x) == nil {");
            w.line(&format!("    {}", set(v, Some("x"))));
            w.line("    return nil");
            w.line("}");
            w.dedent();
            w.line("}");
        }
    };
    let prim = |v: &EnumVariant, f: &dyn Fn(&Primitive) -> bool| {
        has_payload(v) && matches!(&v.ty, TypeRef::Primitive(p) if f(p))
    };
    let json = opts.is_json();
    let takes_text = |v: &EnumVariant| {
        (!has_payload(v) && int_literal(v).is_none() && !is_nil(v))
            || prim(v, &|p| matches!(p, Primitive::Tstr))
            || (json && prim(v, &|p| matches!(p, Primitive::Bstr)))
    };
    let takes_uint = |v: &EnumVariant| {
        int_literal(v).is_some_and(|n| n >= 0)
            || prim(v, &|p| {
                matches!(p, Primitive::Uint | Primitive::Int) || is_float(p)
            })
    };
    let takes_nint = |v: &EnumVariant| {
        int_literal(v).is_some_and(|n| n < 0)
            || prim(v, &|p| matches!(p, Primitive::Int) || is_float(p))
    };

    w.line("switch kindOf(r) {");
    if let Some(v) = nil {
        w.line("case kindNull:");
        w.line(&format!("    {}", set(v, None)));
        w.line("    return nil");
    }
    if !text_lits.is_empty() || tstr.is_some() || json_bytes.is_some() {
        w.line("case kindText:");
        w.indent();
        probe_before(w, &takes_text);
        w.line(&format!("s, err := decText(r, {at})"));
        w.line("if err != nil {");
        w.line("    return err");
        w.line("}");
        if !text_lits.is_empty() {
            w.line("switch s {");
            for v in &text_lits {
                w.line(&format!(
                    "case {}:",
                    go_str(&cddlc_codegen::enum_variant_text(v))
                ));
                w.line(&format!("    {}", set(v, None)));
                w.line("    return nil");
            }
            w.line("}");
        }
        if let Some(v) = tstr {
            w.line(&set(v, Some("s")));
            w.line("return nil");
        }
        if let Some(v) = json_bytes {
            w.line(&format!("if b, err := decBytes(r, {at}); err == nil {{"));
            w.line(&format!("    {}", set(v, Some("b"))));
            w.line("    return nil");
            w.line("}");
        }
        if text_lits.is_empty() && tstr.is_none() {
            w.line("_ = s");
        }
        w.dedent();
    }
    if !pos_lits.is_empty() || uint.is_some() || int.is_some() || float.is_some() {
        w.line("case kindUint:");
        w.indent();
        probe_before(w, &takes_uint);
        w.line(&format!("u, err := decUint(r, {at})"));
        w.line("if err != nil {");
        w.line("    return err");
        w.line("}");
        if !pos_lits.is_empty() {
            w.line("switch u {");
            for (v, n) in &pos_lits {
                w.line(&format!("case {n}:"));
                w.line(&format!("    {}", set(v, None)));
                w.line("    return nil");
            }
            w.line("}");
        }
        if let Some(v) = uint {
            w.line(&set(v, Some("u")));
            w.line("return nil");
        } else if let Some(v) = int.filter(|v| !negative_only(&v.constraints)) {
            // A `nint` alternative takes no unsigned integer.
            w.line("if u <= 9223372036854775807 {");
            w.line(&format!("    {}", set(v, Some("int64(u)"))));
            w.line("    return nil");
            w.line("}");
        } else if let Some(v) = float {
            w.line(&set(v, Some(&format!("{}(u)", go_type(&v.ty)))));
            w.line("return nil");
        } else {
            w.line("_ = u");
        }
        w.dedent();
    }
    if !neg_lits.is_empty() || int.is_some() || float.is_some() {
        w.line("case kindNint:");
        w.indent();
        probe_before(w, &takes_nint);
        w.line(&format!("i, err := decInt(r, {at})"));
        w.line("if err != nil {");
        w.line("    return err");
        w.line("}");
        if !neg_lits.is_empty() {
            w.line("switch i {");
            for (v, n) in &neg_lits {
                w.line(&format!("case {n}:"));
                w.line(&format!("    {}", set(v, None)));
                w.line("    return nil");
            }
            w.line("}");
        }
        if let Some(v) = int {
            w.line(&set(v, Some("i")));
            w.line("return nil");
        } else if let Some(v) = float {
            w.line(&set(v, Some(&format!("{}(i)", go_type(&v.ty)))));
            w.line("return nil");
        } else {
            w.line("_ = i");
        }
        w.dedent();
    }
    if let Some(v) = float {
        w.line("case kindFloat:");
        w.indent();
        w.line(&format!("f, err := decFloat64(r, {at})"));
        w.line("if err != nil {");
        w.line("    return err");
        w.line("}");
        w.line(&set(v, Some(&format!("{}(f)", go_type(&v.ty)))));
        w.line("return nil");
        w.dedent();
    }
    if let Some(v) = boolean {
        w.line("case kindBool:");
        w.indent();
        w.line(&format!("b, err := decBool(r, {at})"));
        w.line("if err != nil {");
        w.line("    return err");
        w.line("}");
        w.line(&set(v, Some("b")));
        w.line("return nil");
        w.dedent();
    }
    if let Some(v) = bytes {
        w.line("case kindBytes:");
        w.indent();
        w.line(&format!("b, err := decBytes(r, {at})"));
        w.line("if err != nil {");
        w.line("    return err");
        w.line("}");
        w.line(&set(v, Some("b")));
        w.line("return nil");
        w.dedent();
    }
    w.line("}");
    for v in e
        .variants
        .iter()
        .filter(|v| has_payload(v) && matches!(&v.ty, TypeRef::Named(_)))
    {
        w.line("{");
        w.indent();
        w.line(&format!("var x {}", go_type(&v.ty)));
        w.line("if unmarshal(r, &x) == nil {");
        w.line(&format!("    {}", set(v, Some("x"))));
        w.line("    return nil");
        w.line("}");
        w.dedent();
        w.line("}");
    }
    match any_item {
        Some(v) => {
            w.line(&format!("x, _ := decItem(r, {at})"));
            w.line(&set(v, Some("x")));
            w.line("return nil");
        }
        None => w.line(&format!(
            "return mismatch({at}, \"one of its variants\", r)"
        )),
    }
    w.dedent();
    w.line("}");
    w.blank();
    emit_encode_decode(w, &name, opts);
}

// ── Array ─────────────────────────────────────────────────────────────────────

/// For an array of a repeated group, the number of members in the group,
/// which sit inline in the array (dgtlrift/cddlc#90).
fn flat_width(a: &ArrayDef, module: &IrModule) -> Option<usize> {
    match (&a.element, a.flat) {
        (TypeRef::Named(n), true) => match module.get(n) {
            Some(TypeDef::Struct(s)) => Some(s.fields.len()),
            _ => None,
        },
        _ => None,
    }
}

fn emit_array(w: &mut IndentWriter, a: &ArrayDef, flat: Option<usize>, opts: &CodegenOptions) {
    let name = go_type_name(&a.name);
    let elem = go_type(&a.element);
    cddlc_codegen::emit_doc_lines(w, a.doc.as_deref(), cddlc_codegen::DocStyle::Line("//"));
    if a.deprecated {
        w.line("//");
        w.line("// Deprecated: marked deprecated in the schema.");
    }
    w.line(&format!("type {name} []{elem}"));
    w.blank();

    let tag = if opts.is_json() { None } else { a.tagged };
    w.line(&format!(
        "// {} writes v as a {} array.",
        marshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v {name}) {}() ([]byte, error) {{",
        marshal_name(opts)
    ));
    w.indent();
    let each = enc_each(&a.element, &format!("[]{elem}(v)"));
    // A repeated group: each record's members, inline.
    let each = if flat.is_some() {
        each.replacen("encodeEach(", "encodeFlat(", 1)
    } else {
        each
    };
    return_encoded(w, tag, &each);
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "// {} reads v from a {} array, checking each item's type.",
        unmarshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v *{name}) {}(data []byte) error {{",
        unmarshal_name(opts)
    ));
    w.indent();
    untag_input(w, tag, &name);
    match flat {
        Some(n) => w.line(&format!(
            "items, err := decodeFlat(r, {n}, {})",
            go_str(&name)
        )),
        None => w.line(&format!("items, err := decodeArray(r, {})", go_str(&name))),
    }
    w.line("if err != nil {");
    w.line("    return err");
    w.line("}");
    w.line(&format!("out := make({name}, 0, len(items))"));
    w.line("for i, r := range items {");
    w.indent();
    w.line(&format!("var x {elem}"));
    match flat {
        // A repeated group's items are its members, inline: an error in one
        // is at the member's index in the array (dgtlrift/cddlc#318).
        Some(n) => {
            w.line("if err := func() error {");
            w.indent();
            emit_decode(w, &a.element, "r", "x", "\"\"");
            w.line("return nil");
            w.dedent();
            w.line("}(); err != nil {");
            w.line(&format!("    return inGroup(i*{n}, err)"));
            w.line("}");
        }
        None => emit_decode(w, &a.element, "r", "x", "fmt.Sprintf(\"[%d]\", i)"),
    }
    w.line("out = append(out, x)");
    w.dedent();
    w.line("}");
    emit_go_count_check(w, &a.occurrence, "len(out)", &a.name, "items of", "");
    w.line("*v = out");
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();
    emit_encode_decode(w, &name, opts);
}

// ── Map ───────────────────────────────────────────────────────────────────────

/// A table (`{ * tstr => uint }`): a Go map (dgtlrift/cddlc#82).
fn emit_map(w: &mut IndentWriter, m: &MapDef, opts: &CodegenOptions) {
    let name = go_type_name(&m.name);
    let key = go_type(&m.key_ty);
    let val = go_type(&m.val_ty);
    cddlc_codegen::emit_doc_lines(w, m.doc.as_deref(), cddlc_codegen::DocStyle::Line("//"));
    if m.deprecated {
        w.line("//");
        w.line("// Deprecated: marked deprecated in the schema.");
    }
    w.line(&format!("type {name} map[{key}]{val}"));
    w.blank();

    let tag = if opts.is_json() { None } else { m.tagged };
    w.line(&format!(
        "// {} writes v as a {} map, in the order of its encoded keys.",
        marshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v {name}) {}() ([]byte, error) {{",
        marshal_name(opts)
    ));
    w.indent();
    let each = format!(
        "encodeTable(map[{key}]{val}(v), func(x {val}) ([]byte, error) {{ return {} }})",
        enc_expr(&m.val_ty, "x")
    );
    return_encoded(w, tag, &each);
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "// {} reads v from a {} map, checking each entry's types.",
        unmarshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v *{name}) {}(data []byte) error {{",
        unmarshal_name(opts)
    ));
    w.indent();
    untag_input(w, tag, &name);
    w.line(&format!(
        "entries, err := decodeTable[{key}](r, {})",
        go_str(&name)
    ));
    w.line("if err != nil {");
    w.line("    return err");
    w.line("}");
    w.line(&format!("out := make({name}, len(entries))"));
    w.line("for k, r := range entries {");
    w.indent();
    w.line(&format!("var x {val}"));
    emit_decode(w, &m.val_ty, "r", "x", "pathSeg(k)");
    w.line("out[k] = x");
    w.dedent();
    w.line("}");
    emit_go_count_check(w, &m.occurrence, "len(out)", &m.name, "entries of", "");
    w.line("*v = out");
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();
    emit_encode_decode(w, &name, opts);
}

// ── Alias ─────────────────────────────────────────────────────────────────────

fn emit_alias(w: &mut IndentWriter, a: &AliasDef, opts: &CodegenOptions) {
    let name = go_type_name(&a.name);
    let inner = go_type(&a.ty);
    cddlc_codegen::emit_doc_lines(w, a.doc.as_deref(), cddlc_codegen::DocStyle::Line("//"));
    if a.deprecated {
        w.line("//");
        w.line("// Deprecated: marked deprecated in the schema.");
    }
    w.line(&format!("type {name} {inner}"));
    w.blank();

    w.line("// Validate checks the CDDL constraints on v.");
    w.line(&format!("func (v {name}) Validate() error {{"));
    w.indent();
    if has_checks(&a.ty, &a.constraints) {
        w.line(&format!("x := {inner}(v)"));
        emit_checks(w, &a.ty, &a.constraints, "x", "\"\"");
    }
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();

    let tag = if opts.is_json() { None } else { a.tagged };
    w.line(&format!(
        "// {} writes v as {}.",
        marshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v {name}) {}() ([]byte, error) {{",
        marshal_name(opts)
    ));
    w.indent();
    w.line("if err := v.Validate(); err != nil {");
    w.line("    return nil, err");
    w.line("}");
    return_encoded(w, tag, &enc_expr(&a.ty, &format!("{inner}(v)")));
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "// {} reads v from {}, checking its type and constraints.",
        unmarshal_name(opts),
        format_name(opts)
    ));
    w.line(&format!(
        "func (v *{name}) {}(data []byte) error {{",
        unmarshal_name(opts)
    ));
    w.indent();
    untag_input(w, tag, &name);
    w.line(&format!("var x {inner}"));
    emit_decode(w, &a.ty, "r", "x", "\"\"");
    w.line(&format!("if err := {name}(x).Validate(); err != nil {{"));
    w.line("    return err");
    w.line("}");
    w.line(&format!("*v = {name}(x)"));
    w.line("return nil");
    w.dedent();
    w.line("}");
    w.blank();
    emit_encode_decode(w, &name, opts);
}

// ── Test file ─────────────────────────────────────────────────────────────────

/// Table helpers (dgtlrift/cddlc#82): entries are written in the order of
/// their encoded keys, so the output is deterministic.
const TABLE_HELPERS: &str = r#"// encodeTable writes a table's entries in the order of their encoded keys.
func encodeTable[K comparable, V any](m map[K]V, val func(V) ([]byte, error)) ([]byte, error) {
	type entry struct{ k, v []byte }
	es := make([]entry, 0, len(m))
	for k, x := range m {
		kb, err := marshal(k)
		if err != nil {
			return nil, err
		}
		vb, err := val(x)
		if err != nil {
			return nil, fmt.Errorf("[%v]: %w", k, err)
		}
		es = append(es, entry{kb, vb})
	}
	slices.SortFunc(es, func(a, b entry) int { return bytes.Compare(a.k, b.k) })
	keys := make([][]byte, len(es))
	vals := make([][]byte, len(es))
	for i, e := range es {
		keys[i], vals[i] = e.k, e.v
	}
	return encodeEntries(keys, vals)
}
"#;

const CBOR_TABLE_HELPERS: &str = r#"// encodeEntries writes encoded keys and values as a CBOR map.
func encodeEntries(keys, vals [][]byte) ([]byte, error) {
	out := head(5, uint64(len(keys)))
	for i, k := range keys {
		out = append(out, k...)
		out = append(out, vals[i]...)
	}
	return out, nil
}

// decodeTable reads a map's entries, each key as a K.
func decodeTable[K comparable](r []byte, at string) (map[K]raw, error) {
	if kindOf(r) != kindMap {
		return nil, mismatch(at, "a map", r)
	}
	var m map[K]raw
	if err := unmarshal(r, &m); err != nil {
		return nil, fmt.Errorf("%s: %w", at, err)
	}
	return m, nil
}
"#;

const JSON_TABLE_HELPERS: &str = r#"// encodeEntries writes encoded keys and values as a JSON object. A key that
// isn't text (an integer) is written as its text, which an integer-keyed Go
// map reads back.
func encodeEntries(keys, vals [][]byte) ([]byte, error) {
	var buf bytes.Buffer
	buf.WriteByte('{')
	for i, k := range keys {
		if i > 0 {
			buf.WriteByte(',')
		}
		if len(k) > 0 && k[0] != '"' {
			buf.WriteByte('"')
			buf.Write(k)
			buf.WriteByte('"')
		} else {
			buf.Write(k)
		}
		buf.WriteByte(':')
		buf.Write(vals[i])
	}
	buf.WriteByte('}')
	return buf.Bytes(), nil
}

// decodeTable reads a map's entries, each key as a K. A JSON key is text:
// integer text is read as the number it writes, if a K takes one (an
// `int / text` key, RFC 9597's `Claim-Label`), and other text as text.
func decodeTable[K comparable](r []byte, at string) (map[K]raw, error) {
	if kindOf(r) != kindMap {
		return nil, mismatch(at, "a map", r)
	}
	var texts map[string]raw
	if err := unmarshal(r, &texts); err != nil {
		return nil, fmt.Errorf("%s: %w", at, err)
	}
	m := make(map[K]raw, len(texts))
	for s, v := range texts {
		var k K
		if !integerText(s) || unmarshal([]byte(s), &k) != nil {
			q, err := marshal(s)
			if err != nil {
				return nil, err
			}
			if err := unmarshal(q, &k); err != nil {
				return nil, fmt.Errorf("%s: key %q: %w", at, s, err)
			}
		}
		m[k] = v
	}
	return m, nil
}

// integerText reports whether s is an integer in decimal, as JSON writes an
// integer key.
func integerText(s string) bool {
	if len(s) > 0 && s[0] == '-' {
		s = s[1:]
	}
	if s == "" {
		return false
	}
	for _, c := range s {
		if c < '0' || c > '9' {
			return false
		}
	}
	return true
}
"#;

/// A map's other entries are written in key order.
const MAP_KEY_ORDER_HELPER: &str = r#"// mapKeyOrder returns a CBOR map's keys in the order they're written: which
// member with a computed key an entry goes to depends on the entries before it
// (dgtlrift/cddlc#136).
func mapKeyOrder(r []byte) ([]mapKey, error) {
	_, n, p, ok := cborHead(r, 0)
	if !ok {
		return nil, decErr(r, "a well-formed map")
	}
	var keys []mapKey
	for i := 0; (n < 0 && p < len(r) && r[p] != 0xff) || (n >= 0 && i < n); i++ {
		kEnd, ok := cborSkip(r, p)
		if !ok {
			return nil, decErr(r, "a well-formed map")
		}
		vEnd, ok := cborSkip(r, kEnd)
		if !ok {
			return nil, decErr(r, "a well-formed map")
		}
		var k mapKey
		if err := cbor.Unmarshal(r[p:kEnd], &k); err != nil {
			return nil, &DecodeError{Path: "$", Expected: "a text or integer key", Found: diag(r[p:kEnd])}
		}
		keys = append(keys, k)
		p = vEnd
	}
	return keys, nil
}"#;

/// JSON's [`MAP_KEY_ORDER_HELPER`]: an object's keys, in the order they're
/// written (dgtlrift/cddlc#136).
const JSON_MAP_KEY_ORDER_HELPER: &str = r#"// mapKeyOrder returns a JSON object's keys in the order they're written:
// which member with a computed key an entry goes to depends on the entries
// before it (dgtlrift/cddlc#136).
func mapKeyOrder(r []byte) ([]mapKey, error) {
	d := json.NewDecoder(bytes.NewReader(r))
	if t, err := d.Token(); err != nil || t != json.Delim('{') {
		return nil, decErr(r, "a well-formed map")
	}
	var keys []mapKey
	for d.More() {
		t, err := d.Token()
		k, ok := t.(string)
		if err != nil || !ok {
			return nil, decErr(r, "a well-formed map")
		}
		var skip json.RawMessage
		if err := d.Decode(&skip); err != nil {
			return nil, decErr(r, "a well-formed map")
		}
		keys = append(keys, k)
	}
	return keys, nil
}"#;

const ENCODED_KEY_ORDER_HELPER: &str = r#"// encodedKeyOrder returns m's keys in the order of their CBOR encodings.
func encodedKeyOrder[K comparable, V any](m map[K]V) []K {
	keys := make([]K, 0, len(m))
	enc := map[K][]byte{}
	for k := range m {
		b, _ := marshal(k)
		enc[k] = b
		keys = append(keys, k)
	}
	sort.Slice(keys, func(i, j int) bool { return bytes.Compare(enc[keys[i]], enc[keys[j]]) < 0 })
	return keys
}"#;

/// Whether a map's other entries have plain `tstr` keys (otherwise they hold
/// their key type; dgtlrift/cddlc#136).
fn text_rest(r: &cddlc_ir::MapRest) -> bool {
    matches!(r.key_ty, TypeRef::Primitive(Primitive::Tstr))
}

/// The Go type of a map's other entries' keys.
fn rest_key_go(r: &cddlc_ir::MapRest) -> String {
    if text_rest(r) {
        "string".into()
    } else {
        go_type(&r.key_ty)
    }
}

const MATCH_HELPER: &str = r#"// matchRecord works out which items of a record each member takes, when the
// array's length doesn't say (dgtlrift/cddlc#134): in order, greedily, with
// backtracking, as CDDL matches a group. bounds holds each member's fewest
// and most items (-1: no most); fit(m, i) says whether item i decodes as
// member m. It returns each member's count, or nil and the furthest item no
// member takes (n when there are too few).
func matchRecord(bounds [][2]int, n int, fit func(m, i int) bool) ([]int, int) {
	need := 0
	for _, b := range bounds {
		need += b[0]
	}
	if n < need {
		return nil, n
	}
	memo := map[[2]int]bool{}
	fits := func(m, i int) bool {
		k := [2]int{m, i}
		if v, ok := memo[k]; ok {
			return v
		}
		v := fit(m, i)
		memo[k] = v
		return v
	}
	counts := make([]int, len(bounds))
	stuck := 0
	var step func(m, i int) bool
	step = func(m, i int) bool {
		if m == len(bounds) {
			if i == n {
				return true
			}
			if i > stuck {
				stuck = i
			}
			return false
		}
		after := 0
		for _, b := range bounds[m+1:] {
			after += b[0]
		}
		limit := n - i - after
		if bounds[m][1] >= 0 && bounds[m][1] < limit {
			limit = bounds[m][1]
		}
		run := 0
		for run < limit && fits(m, i+run) {
			run++
		}
		if run < bounds[m][0] {
			if i+run > stuck {
				stuck = i + run
			}
			return false
		}
		for k := run; k >= bounds[m][0]; k-- {
			counts[m] = k
			if step(m+1, i+k) {
				return true
			}
		}
		return false
	}
	if step(0, 0) {
		return counts, n
	}
	return nil, stuck
}"#;

const SORTED_KEYS_HELPER: &str = r#"// sortedKeys returns m's keys in order.
func sortedKeys[V any](m map[string]V) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}"#;

const TEST_HELPERS: &str = r#"type encodable interface {
	Encode() ([]byte, error)
}

// roundtrip encodes orig, decodes the result and checks it reads back equal.
func roundtrip[T encodable](t *testing.T, orig T, decode func([]byte) (T, error)) {
	t.Helper()
	data, err := orig.Encode()
	if err != nil {
		t.Fatalf("encode: %v", err)
	}
	got, err := decode(data)
	if err != nil {
		t.Fatalf("decode: %v", err)
	}
	if !reflect.DeepEqual(got, orig) {
		t.Fatalf("roundtrip mismatch:\n got  %#v\n want %#v", got, orig)
	}
}

// roundtripBytes encodes orig, decodes the result and checks it encodes the
// same: for a value that may decode as another alternative of its choice, or
// holds one typed any. The same item counts, whatever its maps' key order: an
// any holding a map writes it in Go's map order.
func roundtripBytes[T encodable](t *testing.T, orig T, decode func([]byte) (T, error)) {
	t.Helper()
	data, err := orig.Encode()
	if err != nil {
		t.Fatalf("encode: %v", err)
	}
	got, err := decode(data)
	if err != nil {
		t.Fatalf("decode: %v", err)
	}
	again, err := got.Encode()
	if err != nil {
		t.Fatalf("encode again: %v", err)
	}
	if !reflect.DeepEqual(again, data) && !sameItem(again, data) {
		t.Fatalf("roundtrip mismatch:\n got  %x\n want %x", again, data)
	}
}

// sameItem reports whether a and b encode the same item.
func sameItem(a, b []byte) bool {
	var x, y any
	if unmarshal(a, &x) != nil || unmarshal(b, &y) != nil {
		return false
	}
	return reflect.DeepEqual(x, y)
}

func ptr[T any](v T) *T { return &v }"#;

const CLEAR_ORDER_HELPER: &str = r#"// clearOtherOrder clears the wire order decoding records in a map with several
// computed members, in v and everything it holds, so a decoded value compares
// equal to one built in code (dgtlrift/cddlc#136).
func clearOtherOrder(v reflect.Value) {
	switch v.Kind() {
	case reflect.Pointer:
		if !v.IsNil() {
			clearOtherOrder(v.Elem())
		}
	case reflect.Interface:
		if !v.IsNil() && v.CanSet() {
			x := reflect.New(v.Elem().Type()).Elem()
			x.Set(v.Elem())
			clearOtherOrder(x)
			v.Set(x)
		}
	case reflect.Struct:
		for i := 0; i < v.NumField(); i++ {
			f := v.Field(i)
			if !f.CanSet() {
				continue
			}
			if f.Kind() == reflect.Slice && strings.HasSuffix(f.Type().Elem().Name(), "OtherKey") {
				f.Set(reflect.Zero(f.Type()))
				continue
			}
			clearOtherOrder(f)
		}
	case reflect.Slice, reflect.Array:
		for i := 0; i < v.Len(); i++ {
			clearOtherOrder(v.Index(i))
		}
	case reflect.Map:
		for _, k := range v.MapKeys() {
			x := reflect.New(v.Type().Elem()).Elem()
			x.Set(v.MapIndex(k))
			clearOtherOrder(x)
			v.SetMapIndex(k, x)
		}
	}
}"#;

fn emit_tests(module: &IrModule, pkg: &str, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(4);
    header(&mut w, opts);
    w.blank();
    w.line(&format!("package {pkg}"));
    w.blank();
    let several = module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if !s.more_rests.is_empty()));
    w.line("import (");
    w.line("\t\"reflect\"");
    if several {
        w.line("\t\"strings\"");
    }
    w.line("\t\"testing\"");
    w.line(")");
    w.blank();
    if cddlc_codegen::module_uses_any(module) {
        // An `any` member's test items, in this format (dgtlrift/cddlc#178):
        // `[1, "a"]`, an item that isn't a byte string, and `null`.
        let (sample, null) = if opts.is_json() {
            ("RawItem(`[1,\"a\"]`)", "RawItem(\"null\")")
        } else {
            ("RawItem{0x82, 0x01, 0x61, 0x61}", "RawItem{0xf6}")
        };
        w.line(&format!("func sampleItem() RawItem {{ return {sample} }}"));
        w.blank();
        w.line(&format!("func nullItem() RawItem {{ return {null} }}"));
        w.blank();
    }
    let several = module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if !s.more_rests.is_empty()));
    // A decoded map with several computed members records its other entries'
    // wire order, which a value built in code doesn't (dgtlrift/cddlc#136).
    let helpers = if several {
        TEST_HELPERS.replace(
            "\tif !reflect.DeepEqual(got, orig) {",
            "\tclearOtherOrder(reflect.ValueOf(&got).Elem())\n\tif !reflect.DeepEqual(got, orig) {",
        ) + "\n\n"
            + CLEAR_ORDER_HELPER
    } else {
        TEST_HELPERS.to_string()
    };
    for line in helpers.lines() {
        if line.is_empty() {
            w.blank()
        } else {
            w.line(line)
        }
    }
    w.blank();

    for (_, def) in &module.types {
        match def {
            TypeDef::Struct(s) => emit_struct_tests(&mut w, s, module, opts),
            TypeDef::Enum(e) => emit_enum_tests(&mut w, e, module, opts),
            TypeDef::Alias(a) => emit_alias_tests(&mut w, a, module),
            TypeDef::Array(a) => emit_array_tests(&mut w, a, module),
            TypeDef::Map(m) => emit_map_tests(&mut w, m, module),
        }
    }
    tabify(w.finish())
}

fn test_fn(w: &mut IndentWriter, name: &str, body: &[String]) {
    w.line(&format!("func {name}(t *testing.T) {{"));
    w.indent();
    for l in body {
        for part in l.lines() {
            w.line(part);
        }
    }
    w.dedent();
    w.line("}");
    w.blank();
}

fn emit_struct_tests(
    w: &mut IndentWriter,
    s: &StructDef,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    let name = go_type_name(&s.name);
    for (suffix, explicit) in [("Default", false), ("Explicit", true)] {
        let value = go_struct_value(s, module, explicit, 0);
        test_fn(
            w,
            &format!("Test{name}Roundtrip{suffix}"),
            &[format!(
                "{}(t, {value}, Decode{name})",
                roundtrip_check(&s.name, module)
            )],
        );
    }
    // Decoding keeps the order the other entries came in (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() {
        let n = wire_order_names(s, module);
        let value = go_struct_value(s, module, true, 0);
        test_fn(w, &format!("Test{name}OthersInWireOrder"), &[
            format!("orig := {value}"),
            "data, err := orig.Encode()\nif err != nil {\n    t.Fatal(err)\n}".into(),
            format!("got, err := Decode{name}(data)\nif err != nil {{\n    t.Fatal(err)\n}}"),
            format!("if !reflect.DeepEqual(got.{m}(), orig.{m}()) {{\n    t.Fatalf(\"others:\\n got  %#v\\n want %#v\", got.{m}(), orig.{m}())\n}}", m = n.method),
            format!("if len(got.{}) != len(got.{}()) {{\n    t.Fatalf(\"order has %d entries, others %d\", len(got.{}), len(got.{}()))\n}}", n.field, n.method, n.field, n.method),
        ]);
    }
    if s.tagged.is_some() && !opts.is_json() {
        let value = go_struct_value(s, module, false, 0);
        test_fn(w, &format!("Test{name}EncodeHasTag"), &[
            format!("data, err := {value}.Encode()"),
            "if err != nil {\n    t.Fatal(err)\n}".into(),
            "if data[0]>>5 != 6 {\n    t.Fatalf(\"expected CBOR major type 6 (tag), got %d\", data[0]>>5)\n}".into(),
        ]);
    }
}

/// A test value for one enum variant.
fn go_variant_value(e: &EnumDef, v: &EnumVariant, module: &IrModule, depth: usize) -> String {
    let name = go_type_name(&e.name);
    let vname = to_pascal_case(&v.name);
    if !has_payload(v) {
        return format!("New{name}{vname}()");
    }
    format!(
        "New{name}{vname}({})",
        go_value(&v.ty, &Occurrence::Required, &[], module, true, depth + 1)
    )
}

fn emit_enum_tests(w: &mut IndentWriter, e: &EnumDef, module: &IrModule, opts: &CodegenOptions) {
    let name = go_type_name(&e.name);
    let takes_text = e
        .variants
        .iter()
        .any(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr)));
    for v in &e.variants {
        // In JSON a byte string is text, which a tstr variant decodes first.
        if opts.is_json()
            && takes_text
            && has_payload(v)
            && matches!(&v.ty, TypeRef::Primitive(Primitive::Bstr))
        {
            continue;
        }
        let value = go_variant_value(e, v, module, 0);
        // A map variant with the same members as an earlier one decodes as
        // that one, to the same encoding (dgtlrift/cddlc#192).
        let check = if cddlc_codegen::decodes_as_earlier(e, v, module)
            || (has_payload(v) && type_holds_any_choice(&v.ty, module, &mut Default::default()))
        {
            "roundtripBytes"
        } else {
            "roundtrip"
        };
        test_fn(
            w,
            &format!("Test{name}Roundtrip{}", to_pascal_case(&v.name)),
            &[format!("{check}(t, {value}, Decode{name})")],
        );
    }
    // An integer no literal names is rejected, unless some variant takes any number.
    let lits: Vec<i128> = e.variants.iter().filter_map(int_literal).collect();
    let takes_number = e.variants.iter().any(|v| {
        has_payload(v)
            && matches!(&v.ty,
        TypeRef::Primitive(p) if matches!(p, Primitive::Uint | Primitive::Int) || is_float(p))
    });
    if !lits.is_empty() && !takes_number && e.tagged.is_none() {
        if let Some(other) = (0i128..24).find(|k| !lits.contains(k)) {
            // A CBOR unsigned integer below 24 is the one byte itself.
            let data = if opts.is_json() {
                format!("[]byte(\"{other}\")")
            } else {
                format!("[]byte{{{other}}}")
            };
            test_fn(w, &format!("Test{name}RejectsUnnamedInteger"), &[
                format!("if _, err := Decode{name}({data}); err == nil {{\n    t.Fatal(\"expected an error for an integer no variant names\")\n}}"),
            ]);
        }
    }
}

fn emit_alias_tests(w: &mut IndentWriter, a: &AliasDef, module: &IrModule) {
    let name = go_type_name(&a.name);
    let valid = go_value(
        &a.ty,
        &Occurrence::Required,
        &a.constraints,
        module,
        false,
        1,
    );
    test_fn(
        w,
        &format!("Test{name}RoundtripValid"),
        // Compared as encodings when it holds a choice typed `any`
        // (RFC 9393's `unsigned-coswid`, dgtlrift/cddlc#444).
        &[format!(
            "{}(t, {name}({valid}), Decode{name})",
            roundtrip_check(&a.name, module)
        )],
    );
    if let Some(bad) = go_invalid_value(&a.constraints, &a.ty) {
        test_fn(w, &format!("Test{name}InvalidRejected"), &[
            format!("if _, err := {name}({bad}).Encode(); err == nil {{\n    t.Fatal(\"expected a constraint error\")\n}}"),
        ]);
    }
}

fn emit_array_tests(w: &mut IndentWriter, a: &ArrayDef, module: &IrModule) {
    let name = go_type_name(&a.name);
    // Not when it needs items (`[+ int]`; dgtlrift/cddlc#505).
    if cddlc_codegen::may_be_empty(&a.occurrence) {
        test_fn(
            w,
            &format!("Test{name}RoundtripEmpty"),
            &[format!("roundtrip(t, {name}{{}}, Decode{name})")],
        );
    }
    let item = go_value(&a.element, &Occurrence::Required, &[], module, true, 1);
    let items = vec![item; cddlc_codegen::fill_count(&a.occurrence, 2) as usize];
    test_fn(
        w,
        &format!("Test{name}RoundtripItems"),
        &[format!(
            "{}(t, {name}{{{}}}, Decode{name})",
            roundtrip_check(&a.name, module),
            items.join(", ")
        )],
    );
}

fn emit_map_tests(w: &mut IndentWriter, m: &MapDef, module: &IrModule) {
    let name = go_type_name(&m.name);
    // Not when it needs entries (`{ + tstr => tstr }`; dgtlrift/cddlc#505).
    if cddlc_codegen::may_be_empty(&m.occurrence) {
        test_fn(
            w,
            &format!("Test{name}RoundtripEmpty"),
            &[format!("roundtrip(t, {name}{{}}, Decode{name})")],
        );
    }
    test_fn(
        w,
        &format!("Test{name}RoundtripEntries"),
        &[format!(
            "{}(t, {}, Decode{name})",
            roundtrip_check(&m.name, module),
            go_map_value(m, module, true, 1)
        )],
    );
}

/// The check a test value of `name` gets: `roundtrip`, which compares the
/// decoded value with it, or `roundtripBytes`, which compares their encodings,
/// when it holds a choice typed `any` somewhere. That decodes as a plain CBOR
/// value (a `map[any]any`, a `uint64`), not as the alternative the test built.
fn roundtrip_check(name: &str, module: &IrModule) -> &'static str {
    let mut seen = std::collections::HashSet::new();
    if holds_any_choice(name, module, &mut seen) {
        "roundtripBytes"
    } else {
        "roundtrip"
    }
}

fn holds_any_choice<'a>(
    name: &'a str,
    module: &'a IrModule,
    seen: &mut std::collections::HashSet<&'a str>,
) -> bool {
    if !seen.insert(name) {
        return false;
    }
    let check = |ty: &'a TypeRef, seen: &mut std::collections::HashSet<&'a str>| {
        type_holds_any_choice(ty, module, seen)
    };
    match module.get(name) {
        // Its computed members' keys and values too (RFC 9393's `*
        // any-attribute`, `label => one-or-more<text> / one-or-more<int>`,
        // dgtlrift/cddlc#444).
        Some(TypeDef::Struct(s)) => {
            s.fields.iter().any(|f| check(&f.ty, seen))
                || s.rest
                    .iter()
                    .chain(&s.more_rests)
                    .any(|r| check(&r.key_ty, seen) || check(&r.val_ty, seen))
        }
        Some(TypeDef::Array(a)) => check(&a.element, seen),
        Some(TypeDef::Map(m)) => check(&m.key_ty, seen) || check(&m.val_ty, seen),
        Some(TypeDef::Alias(a)) => check(&a.ty, seen),
        Some(TypeDef::Enum(e)) => e
            .variants
            .iter()
            .any(|v| has_payload(v) && check(&v.ty, seen)),
        None => false,
    }
}

fn type_holds_any_choice<'a>(
    ty: &'a TypeRef,
    module: &'a IrModule,
    seen: &mut std::collections::HashSet<&'a str>,
) -> bool {
    match ty {
        TypeRef::Primitive(_) => false,
        TypeRef::Named(n) => holds_any_choice(n, module, seen),
        TypeRef::Tagged(_, inner) => type_holds_any_choice(inner, module, seen),
        TypeRef::Choice(cs) => match or_null(cs) {
            Some(t) => type_holds_any_choice(t, module, seen),
            None => true,
        },
    }
}

// ── Test values ───────────────────────────────────────────────────────────────

/// Nesting depth past which a named type's test value is not built further.
const MAX_FIXTURE_DEPTH: usize = 4;

/// A table with one entry.
fn go_map_value(m: &MapDef, module: &IrModule, explicit: bool, depth: usize) -> String {
    let key = go_value(
        &m.key_ty,
        &Occurrence::Required,
        &[],
        module,
        explicit,
        depth + 1,
    );
    let val = go_value(
        &m.val_ty,
        &Occurrence::Required,
        &[],
        module,
        explicit,
        depth + 1,
    );
    format!("{}{{{key}: {val}}}", go_type_name(&m.name))
}

/// The smallest test value of `ty` that decodes back to itself, where the
/// fixture's nesting stops (dgtlrift/cddlc#226): its required slices, maps
/// and byte strings empty but not nil (decoding makes them so), an `any` the
/// `null` item, and a struct's required members the same, down to a type
/// already being filled. `None` when the zero value does.
fn go_minimal(
    ty: &TypeRef,
    occ: &Occurrence,
    module: &IrModule,
    seen: &mut Vec<String>,
) -> Option<String> {
    if is_repeated(occ) {
        // The items it needs (dgtlrift/cddlc#505).
        let min = cddlc_codegen::repeat_bounds(occ).0 as usize;
        let item = go_minimal_item(ty, module, seen);
        return Some(format!(
            "{}{{{}}}",
            go_field_type(ty, occ),
            vec![item; min].join(", ")
        ));
    }
    if matches!(occ, Occurrence::Optional) {
        return None;
    }
    match ty {
        TypeRef::Primitive(Primitive::Bstr) => Some("[]byte{}".into()),
        TypeRef::Primitive(Primitive::Any) => Some("nullItem()".into()),
        TypeRef::Primitive(_) | TypeRef::Choice(_) => None,
        TypeRef::Tagged(_, inner) => go_minimal(inner, occ, module, seen),
        TypeRef::Named(n) => {
            let tn = go_type_name(n);
            match module.get(n) {
                // The items or the entry it needs (`[+ int]`; dgtlrift/cddlc#505).
                Some(TypeDef::Array(a)) if !cddlc_codegen::may_be_empty(&a.occurrence) => {
                    let min = cddlc_codegen::fill_count(&a.occurrence, 0) as usize;
                    let item = go_minimal_item(&a.element, module, seen);
                    Some(format!("{tn}{{{}}}", vec![item; min].join(", ")))
                }
                Some(TypeDef::Map(m)) if !cddlc_codegen::may_be_empty(&m.occurrence) => {
                    let key = go_minimal_item(&m.key_ty, module, seen);
                    let val = go_minimal_item(&m.val_ty, module, seen);
                    Some(format!("{tn}{{{key}: {val}}}"))
                }
                Some(TypeDef::Array(_) | TypeDef::Map(_)) => Some(format!("{tn}{{}}")),
                // A variant that doesn't nest (dgtlrift/cddlc#224).
                Some(TypeDef::Enum(e)) => e
                    .variants
                    .iter()
                    .find(|v| !matches!(v.ty, TypeRef::Named(_)))
                    .map(|v| go_variant_value(e, v, module, MAX_FIXTURE_DEPTH)),
                Some(TypeDef::Alias(a)) => go_minimal(&a.ty, &Occurrence::Required, module, seen)
                    .map(|v| format!("{tn}({v})")),
                Some(TypeDef::Struct(s)) if !seen.contains(&n.to_string()) => {
                    seen.push(n.to_string());
                    let fields: Vec<String> = s
                        .fields
                        .iter()
                        .filter_map(|f| {
                            // A required member with a literal, range or
                            // `.regexp` holds a value it allows, which
                            // doesn't nest (webdriver-bidi's `type: "node"`,
                            // dgtlrift/cddlc#443).
                            // So does one of an alias of a primitive with
                            // one (RFC 8727's `IDtype`; dgtlrift/cddlc#505).
                            let alias_constrained = matches!(&f.ty, TypeRef::Named(n)
                                if matches!(module.get(n), Some(TypeDef::Alias(a))
                                    if matches!(a.ty, TypeRef::Primitive(_))
                                        && !a.constraints.is_empty()));
                            let constrained = (matches!(f.ty, TypeRef::Primitive(_))
                                && !f.constraints.is_empty()
                                || alias_constrained)
                                && matches!(f.occurrence, Occurrence::Required);
                            let v = if constrained {
                                go_value(
                                    &f.ty,
                                    &f.occurrence,
                                    &f.constraints,
                                    module,
                                    false,
                                    MAX_FIXTURE_DEPTH,
                                )
                            } else {
                                go_minimal(&f.ty, &f.occurrence, module, seen)?
                            };
                            // A required pointer member points at it (dgtlrift/cddlc#221).
                            let v = if is_ptr(&s.name, &f.name) {
                                format!("ptr({v})")
                            } else {
                                v
                            };
                            Some(format!("{}: {v}", go_field_name(&f.name)))
                        })
                        .collect();
                    seen.pop();
                    Some(format!("{tn}{{{}}}", fields.join(", ")))
                }
                _ => None,
            }
        }
    }
}

/// One item of a [`go_minimal`] slice or map: its least value, or the zero
/// value of a type that doesn't nest.
fn go_minimal_item(ty: &TypeRef, module: &IrModule, seen: &mut Vec<String>) -> String {
    if let Some(v) = go_minimal(ty, &Occurrence::Required, module, seen) {
        return v;
    }
    match ty {
        TypeRef::Named(n)
            if matches!(
                module.get(n),
                Some(TypeDef::Struct(_) | TypeDef::Enum(_) | TypeDef::Array(_) | TypeDef::Map(_))
            ) =>
        {
            format!("{}{{}}", go_type_name(n))
        }
        _ => go_value(
            ty,
            &Occurrence::Required,
            &[],
            module,
            false,
            MAX_FIXTURE_DEPTH,
        ),
    }
}

fn go_struct_value(s: &StructDef, module: &IrModule, explicit: bool, depth: usize) -> String {
    let mut fields: Vec<String> = s
        .fields
        .iter()
        .map(|f| {
            let v = go_value(
                &f.ty,
                &f.occurrence,
                &f.constraints,
                module,
                explicit,
                depth + 1,
            );
            // A required pointer member points at a value (dgtlrift/cddlc#221).
            let v = if is_ptr(&s.name, &f.name) {
                format!("ptr({v})")
            } else {
                v
            };
            format!("{}: {v}", go_field_name(&f.name))
        })
        .collect();
    // One other entry when explicit or when the map needs one; else none (nil).
    // A later computed member gets one only when it needs one, with a key no
    // member before it takes (dgtlrift/cddlc#136).
    for (n, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if !((n == 0 && explicit) || min > 0) {
            continue;
        }
        let v = go_value(
            &r.val_ty,
            &Occurrence::Required,
            &[],
            module,
            explicit,
            depth + 1,
        );
        let mut entries = Vec::new();
        for i in 0..min.max(1) {
            let key = if matches!(r.key_ty, TypeRef::Primitive(Primitive::Tstr)) {
                go_str(&cddlc_codegen::rest_text_key(s, n, i as usize))
            } else {
                go_rest_test_key(r, module, explicit, depth, n as u64 * 100 + i)
            };
            entries.push(format!("{key}: {v}"));
        }
        fields.push(format!(
            "{}: map[{}]{}{{{}}}",
            go_field_name(&r.name),
            rest_key_go(r),
            go_type(&r.val_ty),
            entries.join(", ")
        ));
    }
    format!("{}{{{}}}", go_type_name(&s.name), fields.join(", "))
}

/// A test key for a map's other entries that no named member has: text, or
/// 1000 + n for an integer key (-1000 - n when only negative ones fit), through
/// an enum's integer alternative (dgtlrift/cddlc#136).
fn go_rest_test_key(
    r: &cddlc_ir::MapRest,
    module: &IrModule,
    explicit: bool,
    depth: usize,
    n: u64,
) -> String {
    let text = if n == 0 {
        "\"other-key\"".to_owned()
    } else {
        format!("\"other-key-{n}\"")
    };
    let int = |cs: &[Constraint]| {
        if negative_only(cs) {
            format!("{}", -1000 - n as i64)
        } else {
            format!("{}", 1000 + n)
        }
    };
    match &r.key_ty {
        TypeRef::Primitive(Primitive::Tstr) => text,
        TypeRef::Primitive(Primitive::Int) => format!("int64({})", int(&[])),
        TypeRef::Primitive(Primitive::Uint) => format!("uint64({})", int(&[])),
        // A choice (`any`) of those, the same way (RFC 9581's `* (int/tstr)
        // => any`, whose `-1` is a member's key, dgtlrift/cddlc#435).
        TypeRef::Choice(cs)
            if cs
                .iter()
                .any(|c| matches!(c, TypeRef::Primitive(Primitive::Tstr))) =>
        {
            text
        }
        TypeRef::Choice(cs)
            if cs
                .iter()
                .any(|c| matches!(c, TypeRef::Primitive(Primitive::Int))) =>
        {
            format!("int64({})", int(&[]))
        }
        TypeRef::Named(name) => match module.get(name) {
            Some(TypeDef::Enum(e)) => match e.variants.iter().find(|v| {
                matches!(v.ty, TypeRef::Primitive(Primitive::Int | Primitive::Uint))
                    && (v.constraints.is_empty() || negative_only(&v.constraints))
            }) {
                Some(v) => format!(
                    "New{}{}({})",
                    go_type_name(name),
                    go_type_name(&v.name),
                    int(&v.constraints)
                ),
                None => go_value(
                    &r.key_ty,
                    &Occurrence::Required,
                    &[],
                    module,
                    explicit,
                    depth + 1,
                ),
            },
            Some(TypeDef::Alias(a))
                if matches!(a.ty, TypeRef::Primitive(Primitive::Int | Primitive::Uint))
                    && (a.constraints.is_empty() || negative_only(&a.constraints)) =>
            {
                format!("{}({})", go_type_name(name), int(&a.constraints))
            }
            _ => go_value(
                &r.key_ty,
                &Occurrence::Required,
                &[],
                module,
                explicit,
                depth + 1,
            ),
        },
        _ => go_value(
            &r.key_ty,
            &Occurrence::Required,
            &[],
            module,
            explicit,
            depth + 1,
        ),
    }
}

/// Whether constraints let an integer be only negative (`nint`).
fn negative_only(cs: &[Constraint]) -> bool {
    cs.iter()
        .any(|c| matches!(c, Constraint::ValueRangeInt { min: None, max: Some(m), .. } if *m < 0))
}

/// A Go literal of primitive type `p`, typed so it can't default to `int`.
fn typed_literal(p: &Primitive, lit: &LiteralValue) -> Option<String> {
    let l = go_literal(lit)?;
    Some(match p {
        Primitive::Tstr | Primitive::Bool => l,
        _ => format!("{}({l})", go_primitive(p)),
    })
}

/// A valid test value: the literal a type is pinned to, a value inside its
/// constraints, or a default/explicit value.
fn go_value(
    ty: &TypeRef,
    occ: &Occurrence,
    constraints: &[Constraint],
    module: &IrModule,
    explicit: bool,
    depth: usize,
) -> String {
    match occ {
        Occurrence::Optional if !explicit => return "nil".into(),
        // A choice's field is `*any`, so its pointer must be one too; a
        // type-or-null's is `**T` (RFC 9321's `? id: text / null`).
        Occurrence::Optional if matches!(ty, TypeRef::Choice(cs) if or_null(cs).is_none()) => {
            return format!(
                "ptr[any]({})",
                go_value(
                    ty,
                    &Occurrence::Required,
                    constraints,
                    module,
                    explicit,
                    depth
                )
            );
        }
        Occurrence::Optional => {
            return format!(
                "ptr({})",
                go_value(
                    ty,
                    &Occurrence::Required,
                    constraints,
                    module,
                    explicit,
                    depth
                )
            )
        }
        // As many items as the member needs (`+`: one, `2*3`: two).
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            let item = go_value(
                ty,
                &Occurrence::Required,
                constraints,
                module,
                explicit,
                depth,
            );
            let items: Vec<String> = (0..cddlc_codegen::repeat_bounds(occ).0)
                .map(|_| item.clone())
                .collect();
            return format!("[]{}{{{}}}", go_type(ty), items.join(", "));
        }
        Occurrence::Required => {}
    }
    if let Some(p) = base_primitive(ty) {
        if let Some(l) = constraints.iter().find_map(|c| match c {
            Constraint::Eq(LiteralValue::Bytes(b))
                if matches!(p, Primitive::Bstr | Primitive::Any) =>
            {
                Some(go_bytes_lit(b))
            }
            Constraint::Eq(v) if literal_fits(v, p) => typed_literal(p, v),
            _ => None,
        }) {
            return l;
        }
        // Text its `.regexp` takes (dgtlrift/cddlc#351).
        if matches!(p, Primitive::Tstr) {
            if let Some(t) = cddlc_codegen::regexp_text_sample(constraints) {
                return go_str(&t);
            }
        }
        for c in constraints {
            match (c, p) {
                // `.bits`: every allowed bit set (dgtlrift/cddlc#107).
                (Constraint::Bits(b), Primitive::Uint) => {
                    return format!("uint64({:#x})", cddlc_codegen::bits_mask_u64(b))
                }
                (Constraint::Bits(b), Primitive::Bstr) => {
                    return go_bytes_lit(&cddlc_codegen::bits_mask_bytes(b))
                }
                (
                    Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. },
                    Primitive::Tstr,
                ) => return go_str(&"a".repeat(*n)),
                (
                    Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. },
                    Primitive::Bstr,
                ) => return format!("make([]byte, {n})"),
                // An integer inside its bounds, a `uint` with an int range
                // too (RFC 9171's `block-number: (uint .gt 1)`,
                // dgtlrift/cddlc#440).
                (
                    Constraint::ValueRangeInt { .. } | Constraint::ValueRangeUint { .. },
                    Primitive::Uint | Primitive::Int,
                ) => match cddlc_codegen::constrained_sample(p, constraints) {
                    Some(cddlc_codegen::SampleValue::Uint(n)) => return format!("uint64({n})"),
                    Some(cddlc_codegen::SampleValue::Int(n)) => return format!("int64({n})"),
                    _ => {}
                },
                // A float inside its bounds (dgtlrift/cddlc#360).
                (Constraint::ValueRangeF64 { .. }, _) if is_float(p) => {
                    let v =
                        cddlc_ir::float_range_sample(constraints, if explicit { 1.5 } else { 0.0 });
                    if let Some(v) = v {
                        let width = if matches!(p, Primitive::Float16 | Primitive::Float32) {
                            "float32"
                        } else {
                            "float64"
                        };
                        return format!("{width}({v:?})");
                    }
                }
                _ => {}
            }
        }
    }
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => (if explicit { "uint64(42)" } else { "uint64(0)" }).into(),
            Primitive::Int => (if explicit { "int64(-1)" } else { "int64(0)" }).into(),
            Primitive::Bool => explicit.to_string(),
            // 1.5 is exact as a float32, so it reads back unchanged from any decoder.
            Primitive::Float16 | Primitive::Float32 => (if explicit {
                "float32(1.5)"
            } else {
                "float32(0)"
            })
            .into(),
            Primitive::Float64 | Primitive::Float => (if explicit {
                "float64(1.5)"
            } else {
                "float64(0)"
            })
            .into(),
            Primitive::Tstr => (if explicit { "\"hello\"" } else { "\"\"" }).into(),
            Primitive::Bstr => (if explicit {
                "[]byte{0x01, 0x02}"
            } else {
                "[]byte{}"
            })
            .into(),
            // The test file's items, for its format (dgtlrift/cddlc#178).
            Primitive::Any => (if explicit {
                "sampleItem()"
            } else {
                "nullItem()"
            })
            .into(),
            Primitive::Null | Primitive::Undefined => "Null{}".into(),
        },
        TypeRef::Tagged(_, inner) => go_value(
            inner,
            &Occurrence::Required,
            constraints,
            module,
            explicit,
            depth,
        ),
        // A pointer to the type's value (dgtlrift/cddlc#224).
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "ptr({})",
            go_value(
                or_null(cs).unwrap(),
                &Occurrence::Required,
                &[],
                module,
                explicit,
                depth
            )
        ),
        // A choice's first alternative (nil would be null, not a valid value).
        TypeRef::Choice(alts) => match alts.first() {
            Some(first) => go_value(first, &Occurrence::Required, &[], module, explicit, depth),
            None => "nil".into(),
        },
        TypeRef::Named(n) => {
            let tn = go_type_name(n);
            // An alias doesn't nest: it's its type's value even past the
            // limit, where `T{}` wouldn't compile (`IDtype` is a string,
            // RFC 8727's `iodef-SameDomainContact` 121; dgtlrift/cddlc#437).
            // Nor does a type that doesn't hold itself (dgtlrift/cddlc#441).
            if depth > MAX_FIXTURE_DEPTH
                && !matches!(module.get(n), Some(TypeDef::Alias(_)))
                && cddlc_codegen::reaches_itself(n, module)
            {
                // The nesting stops here, with a value that decodes back to
                // itself (dgtlrift/cddlc#226).
                return go_minimal(ty, &Occurrence::Required, module, &mut Vec::new())
                    .unwrap_or_else(|| format!("{tn}{{}}"));
            }
            match module.get(n) {
                Some(TypeDef::Struct(s)) => go_struct_value(s, module, explicit, depth),
                Some(TypeDef::Alias(a)) => format!(
                    "{tn}({})",
                    go_value(
                        &a.ty,
                        &Occurrence::Required,
                        &a.constraints,
                        module,
                        explicit,
                        depth + 1
                    )
                ),
                // Its first variant; where a named one would stop the
                // nesting, one that doesn't nest, if it has one
                // (`link = next / null`; dgtlrift/cddlc#224).
                // Not `null` if another doesn't nest: an optional member's
                // `null` reads back as absent (dgtlrift/cddlc#505).
                Some(TypeDef::Enum(e)) => e
                    .variants
                    .iter()
                    .find(|v| {
                        depth + 1 < MAX_FIXTURE_DEPTH
                            || !matches!(
                                v.ty,
                                TypeRef::Named(_) | TypeRef::Primitive(Primitive::Null)
                            )
                    })
                    .or_else(|| {
                        e.variants.iter().find(|v| {
                            matches!(&v.ty, TypeRef::Named(m) if !cddlc_codegen::reaches_itself(m, module))
                        })
                    })
                    .or_else(|| e.variants.iter().find(|v| !matches!(v.ty, TypeRef::Named(_))))
                    .or(e.variants.first())
                    .map(|v| go_variant_value(e, v, module, depth))
                    .unwrap_or_else(|| format!("{tn}{{}}")),
                // The items it needs (`[+ int]`; dgtlrift/cddlc#505).
                Some(TypeDef::Array(a)) if !cddlc_codegen::may_be_empty(&a.occurrence) => {
                    // An item of a choice of named types is an `any`, which
                    // decodes to a Go map, in no fixed order: its least value
                    // (RFC 8727's `iodef-Impact`).
                    let any_item = matches!(&a.element, TypeRef::Choice(cs)
                        if cs.iter().any(|c| matches!(c, TypeRef::Named(_))));
                    let item = go_value(
                        &a.element,
                        &Occurrence::Required,
                        &[],
                        module,
                        explicit && !any_item,
                        depth + 1,
                    );
                    let n = cddlc_codegen::fill_count(&a.occurrence, 0) as usize;
                    format!("{tn}{{{}}}", vec![item; n].join(", "))
                }
                Some(TypeDef::Array(_)) => format!("{tn}{{}}"),
                Some(TypeDef::Map(m)) => go_map_value(m, module, explicit, depth),
                None => format!("{tn}{{}}"),
            }
        }
    }
}

/// A value just outside an alias's constraints, if there is a simple one.
fn go_invalid_value(constraints: &[Constraint], ty: &TypeRef) -> Option<String> {
    let p = base_primitive(ty)?;
    for c in constraints {
        match (c, p) {
            (Constraint::SizeExact(n), Primitive::Tstr) => return Some(go_str(&"a".repeat(n + 1))),
            (Constraint::SizeExact(n), Primitive::Bstr | Primitive::Any) => {
                return Some(format!("make([]byte, {})", n + 1))
            }
            (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Int) if *lo > i64::MIN => {
                return Some(format!("int64({})", lo - 1))
            }
            (Constraint::ValueRangeUint { min: Some(lo), .. }, Primitive::Uint) if *lo > 0 => {
                return Some(format!("uint64({})", lo - 1))
            }
            (Constraint::ValueRangeUint { max: Some(hi), .. }, Primitive::Uint)
                if *hi < u64::MAX =>
            {
                return Some(format!("uint64({})", hi + 1))
            }
            // `.bits`: the lowest bit it doesn't allow.
            (Constraint::Bits(b), Primitive::Uint | Primitive::Bstr) => {
                let Some(bad) = (0u64..64).find(|n| !b.contains(n)) else {
                    continue;
                };
                if *p == Primitive::Uint {
                    return Some(format!("uint64({:#x})", 1u64 << bad));
                }
                let mut bytes = vec![0u8; bad as usize / 8 + 1];
                bytes[bad as usize / 8] = 1 << (bad % 8);
                return Some(go_bytes_lit(&bytes));
            }
            _ => {}
        }
    }
    None
}

/// Text as a Go string literal: control characters escaped as Go
/// writes them, not as Rust's `\u{7}` (dgtlrift/cddlc#137).
fn q_lit<S: AsRef<str> + ?Sized>(s: &S) -> String {
    cddlc_codegen::string_literal(s.as_ref(), cddlc_codegen::StringSyntax::Go)
}

/// A map key as a step of a path: `.name`, `["a b"]` or `[1]` (dgtlrift/cddlc#164).
fn key_step(key: &cddlc_ir::FieldKey) -> String {
    match key {
        cddlc_ir::FieldKey::Text(t) => {
            let name = t
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && t.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if name {
                format!(".{t}")
            } else {
                format!("[{}]", cddlc_codegen::describe::json_quote(t))
            }
        }
        cddlc_ir::FieldKey::Uint(n) => format!("[{n}]"),
        cddlc_ir::FieldKey::Int(n) => format!("[{n}]"),
        #[allow(unreachable_patterns)]
        _ => String::new(),
    }
}

/// A struct member's step, as a Go string literal: its key in a map, its
/// position in a record.
fn member_step(s: &StructDef, f: &cddlc_ir::FieldDef) -> String {
    if s.encoding == cddlc_ir::StructEncoding::Array {
        let i = s.fields.iter().position(|x| x.name == f.name).unwrap_or(0);
        go_str(&format!("[{i}]"))
    } else {
        go_str(&key_step(&f.key))
    }
}
