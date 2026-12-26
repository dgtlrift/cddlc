/// Node.js / TypeScript backend for cddlc.
///
/// Emits a complete npm package:
///   <module>-{cbor,json}/
///     package.json          ← ESM, optional cborg runtime, jest+ts-jest
///     tsconfig.json         ← TypeScript 5 strict
///     src/<module>.ts       ← interfaces + encode/decode functions
///     tests/roundtrip.test.ts ← Jest roundtrip tests
use cddlc_codegen::{
    to_pascal_case, to_snake_case, Backend, CodegenError, CodegenOptions, CodegenOutput,
    GeneratedFile, IndentWriter,
};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, FieldDef, FieldKey, IrModule,
    LiteralValue, MapDef, Occurrence, Primitive, StructDef, TypeDef, TypeRef,
};

/// Self-contained streaming CBOR encoder emitted into every generated file.
/// cborg v4 exposes only a high-level `encode()` function; there is no
/// streaming `Encoder` class.  This thin class satisfies the generated code's
/// `startMap / text / uint / float32 / writeBytes / finish` interface while
/// keeping cborg only for the decode path.
const CBOR_ENCODER_CLASS: &str = r#"class CborEncoder {
  private _buf: Uint8Array[] = [];

  private _head(major: number, n: number | bigint): void {
    const v = typeof n === 'bigint' ? n : BigInt(n);
    if (v < 24n) {
      this._buf.push(new Uint8Array([(major << 5) | Number(v)]));
    } else if (v < 0x100n) {
      this._buf.push(new Uint8Array([(major << 5) | 24, Number(v)]));
    } else if (v < 0x10000n) {
      this._buf.push(new Uint8Array([(major << 5) | 25, Number(v >> 8n), Number(v & 0xffn)]));
    } else if (v < 0x100000000n) {
      const b = new Uint8Array(5); b[0] = (major << 5) | 26;
      new DataView(b.buffer).setUint32(1, Number(v)); this._buf.push(b);
    } else {
      const b = new Uint8Array(9); b[0] = (major << 5) | 27;
      new DataView(b.buffer).setBigUint64(1, v); this._buf.push(b);
    }
  }

  startMap(n: number): void { this._head(5, n); }
  endMap(): void {}
  startArray(n: number): void { this._head(4, n); }
  endArray(): void {}

  text(s: string): void {
    const b = new TextEncoder().encode(s);
    this._head(3, b.length);
    this._buf.push(b);
  }

  uint(n: bigint | number): void { this._head(0, n); }

  int(n: bigint | number): void {
    const v = typeof n === 'bigint' ? n : BigInt(n);
    if (v >= 0n) { this._head(0, v); } else { this._head(1, -v - 1n); }
  }

  float32(n: number): void {
    const b = new Uint8Array(5); b[0] = 0xfa;
    new DataView(b.buffer).setFloat32(1, n); this._buf.push(b);
  }

  /** A float16 member: a CBOR float16, rounded to nearest even (dgtlrift/cddlc#137). */
  float16(n: number): void {
    const dv = new DataView(new ArrayBuffer(4));
    dv.setFloat32(0, n);
    const f = dv.getUint32(0);
    const sign = (f >>> 16) & 0x8000;
    const exp = (f >>> 23) & 0xff;
    let mant = f & 0x7fffff;
    let h: number;
    const e = exp - 127 + 15;
    if (exp === 0xff) h = sign | 0x7c00 | (mant !== 0 ? 0x200 : 0);
    else if (e >= 0x1f) h = sign | 0x7c00;
    else if (e <= 0) {
      if (e < -10) h = sign;
      else {
        mant |= 0x800000;
        const shift = 14 - e;
        let v = mant >>> shift;
        const rem = mant & ((1 << shift) - 1), half = 1 << (shift - 1);
        if (rem > half || (rem === half && (v & 1) === 1)) v++;
        h = sign | v;
      }
    } else {
      let v = (e << 10) | (mant >>> 13);
      const rem = mant & 0x1fff;
      if (rem > 0x1000 || (rem === 0x1000 && (v & 1) === 1)) v++;
      h = sign | v;
    }
    this._buf.push(new Uint8Array([0xf9, h >> 8, h & 0xff]));
  }

  float64(n: number): void {
    const b = new Uint8Array(9); b[0] = 0xfb;
    new DataView(b.buffer).setFloat64(1, n); this._buf.push(b);
  }

  bool(v: boolean): void { this._buf.push(new Uint8Array([v ? 0xf5 : 0xf4])); }
  null(): void { this._buf.push(new Uint8Array([0xf6])); }

  bytes(b: Uint8Array): void { this._head(2, b.length); this._buf.push(b); }
  tag(n: number | bigint): void { this._head(6, n); }
  writeBytes(b: Uint8Array): void { this._buf.push(b); }

  finish(): Uint8Array {
    const out = $concat(this._buf);
    return $DCBOR && out.length > 0 ? $dcborItem(out, 0)[0] : out;
  }
}

function $concat(parts: Uint8Array[]): Uint8Array {
  const len = parts.reduce((s, c) => s + c.length, 0);
  const out = new Uint8Array(len); let off = 0;
  for (const c of parts) { out.set(c, off); off += c.length; }
  return out;
}

/** Orders two encodings bytewise, a prefix first. */
function $bytesCmp(a: Uint8Array, b: Uint8Array): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) return a[i]! - b[i]!;
  return a.length - b.length;
}

/** dCBOR (dgtlrift/cddlc#506): the item at b[i] with every map's entries in
 *  the order of their encoded keys (RFC 8949 §4.2.1), and where it ends. */
function $dcborItem(b: Uint8Array, i: number): [Uint8Array, number] {
  const ib = b[i]!, mt = ib >> 5, ai = ib & 31, indef = ai === 31;
  let j = i + 1, v = ai;
  if (ai >= 24 && ai <= 27) {
    const n = 1 << (ai - 24); v = 0;
    for (let k = 0; k < n; k++) v = v * 256 + b[j + k]!;
    j += n;
  }
  if (mt === 2 || mt === 3) {
    if (!indef) return [b.subarray(i, j + v), j + v];
    let k = j;
    while (b[k] !== 0xff) k = $dcborItem(b, k)[1];
    return [b.subarray(i, k + 1), k + 1];
  }
  if (mt === 4 || mt === 5) {
    const parts: Uint8Array[] = [b.subarray(i, j)];
    let k = j;
    while (indef ? b[k] !== 0xff : parts.length - 1 < v * (mt - 3)) {
      const [p, n] = $dcborItem(b, k); parts.push(p); k = n;
    }
    if (mt === 5) {
      const es: [Uint8Array, Uint8Array][] = [];
      for (let x = 1; x < parts.length; x += 2) es.push([parts[x]!, parts[x + 1]!]);
      es.sort((x, y) => $bytesCmp(x[0], y[0]));
      parts.length = 1;
      for (const [x, y] of es) parts.push(x, y);
    }
    if (indef) { parts.push(b.subarray(k, k + 1)); k += 1; }
    return [$concat(parts), k];
  }
  if (mt === 6) {
    const [p, k] = $dcborItem(b, j);
    return [$concat([b.subarray(i, j), p]), k];
  }
  return [b.subarray(i, j), j];
}"#;

pub struct NodeJsBackend;

impl Backend for NodeJsBackend {
    fn language_name(&self) -> &str {
        "Node.js"
    }
    fn file_extension(&self) -> &str {
        "ts"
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
        cddlc_codegen::check_rest_keys(module, opts, "Node", true)?;
        cddlc_codegen::check_several_rests(module, "Node", opts)?;
        REST_NON_TEXT.with(|set| {
            *set.borrow_mut() = module
                .types
                .values()
                .filter_map(|d| match d {
                    TypeDef::Struct(s) => Some(s.rest.iter().chain(&s.more_rests)),
                    _ => None,
                })
                .flatten()
                .filter(|r| !cddlc_codegen::rest_keys_are_text(r, module))
                .filter_map(|r| match &r.key_ty {
                    TypeRef::Named(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect();
        });
        NULLABLE_ENUMS.with(|n| {
            *n.borrow_mut() = module
                .types
                .iter()
                .filter(|(_, d)| {
                    matches!(d, TypeDef::Enum(e) if e.variants.iter().any(|v| matches!(v.ty, TypeRef::Primitive(Primitive::Null))))
                })
                .map(|(k, _)| k.to_string())
                .collect()
        });
        NULL_ALIASES.with(|n| {
            *n.borrow_mut() = module
                .types
                .iter()
                .filter(
                    |(_, d)| matches!(d, TypeDef::Alias(a) if alias_holds_null(&a.ty, module, 0)),
                )
                .map(|(k, _)| k.to_string())
                .collect()
        });
        let name = module.name.as_str();
        let fmt_tag = if opts.is_json() { "json" } else { "cbor" };
        let crate_dir = format!("{name}-{fmt_tag}");

        Ok(CodegenOutput {
            files: vec![
                GeneratedFile {
                    path: format!("{crate_dir}/package.json"),
                    content: emit_package_json(name, opts),
                },
                GeneratedFile {
                    path: format!("{crate_dir}/tsconfig.json"),
                    content: emit_tsconfig(opts),
                },
                GeneratedFile {
                    path: format!("{crate_dir}/src/{name}.ts"),
                    content: emit_source(module, opts),
                },
                GeneratedFile {
                    path: format!("{crate_dir}/tests/roundtrip.test.ts"),
                    content: emit_tests(module, opts),
                },
                // Generated code: prettier, run in the package, leaves it as is.
                GeneratedFile {
                    path: format!("{crate_dir}/.prettierignore"),
                    content: cddlc_codegen::PRETTIER_IGNORE.to_owned(),
                },
            ],
        })
    }
}

// ── package.json ──────────────────────────────────────────────────────────────

fn emit_package_json(name: &str, opts: &CodegenOptions) -> String {
    // JSON has no comments: npm ignores a "//" member, so the header goes there.
    let header = cddlc_codegen::header_json(opts, 4);
    let fmt_tag = if opts.is_json() { "json" } else { "cbor" };
    let deps = if opts.is_json() {
        // JSON and Buffer are Node.js builtins — no extra runtime needed
        r#"  "dependencies": {}"#.to_owned()
    } else {
        format!(
            r#"  "dependencies": {{
    "cborg": "^7.0.0"
  }}"#
        )
    };
    // `npm test` runs jest as real ESM (`--experimental-vm-modules`): cborg exports
    // only an `import` entry, which jest's default CommonJS resolution can't load.
    // `roots` keeps jest to `tests/`, since `tsc` also writes compiled copies of
    // the tests to `dist/tests` (dgtlrift/cddlc#19).
    format!(
        r#"{{
  "//": [
{header}
  ],
  "name": "{name}-{fmt_tag}",
  "version": "0.1.0",
  "description": "@generated by cddlc",
  "type": "module",
  "main": "./dist/src/{name}.js",
  "types": "./dist/src/{name}.d.ts",
  "scripts": {{
    "build": "tsc",
    "test":  "node --experimental-vm-modules node_modules/jest/bin/jest.js"
  }},
{deps},
  "devDependencies": {{
    "@types/jest":    "^30.0.0",
    "@types/node":    "^24.0.0",
    "jest":           "^30.0.0",
    "ts-jest":        "^29.4.0",
    "typescript":     "^6.0.0"
  }},
  "jest": {{
    "preset":        "ts-jest/presets/default-esm",
    "testEnvironment": "node",
    "roots":         ["<rootDir>/tests"],
    "extensionsToTreatAsEsm": [".ts"],
    "moduleNameMapper": {{
      "^(\\.{{1,2}}/.+)\\.js$": "$1"
    }},
    "transform": {{
      "^.+\\.tsx?$": ["ts-jest", {{ "useESM": true }}]
    }}
  }}
}}
"#
    )
}

// ── tsconfig.json ─────────────────────────────────────────────────────────────

fn emit_tsconfig(opts: &CodegenOptions) -> String {
    // tsc reads tsconfig.json as JSON with comments.
    cddlc_codegen::header_text(opts, cddlc_codegen::CommentStyle::Slash)
        + r#"{
  "compilerOptions": {
    "target":           "ES2022",
    "module":           "ES2022",
    "moduleResolution": "bundler",
    "lib":              ["ES2022"],
    "outDir":           "./dist",
    "rootDir":          ".",
    "strict":           true,
    "noUncheckedIndexedAccess": true,
    "exactOptionalPropertyTypes": false,
    "declaration":      true,
    "declarationMap":   true,
    "sourceMap":        true,
    "types":            ["node", "jest"],
    "esModuleInterop":  true,
    "skipLibCheck":     true
  },
  "include": ["src/**/*", "tests/**/*"],
  "exclude": ["node_modules", "dist"]
}
"#
}

// ── CBOR floats ───────────────────────────────────────────────────────────────

/// A float as decoded when it must stay distinct from an integer. `valueOf`
/// keeps `Number(x)` and arithmetic working wherever a plain number was expected.
const CBOR_FLOAT_HELPER: &str = r#"/** A CBOR float, kept apart from integers so `1.0` doesn't read as `1`. */
export class CborFloat {
  constructor(readonly value: number) {}
  valueOf(): number { return this.value; }
}"#;

/// cborg returns small integers and floats alike as `number`. In a module with
/// an enum that has both an integer and a float variant, decoding uses this
/// tokenizer, which wraps every float in a `CborFloat` (a float token is
/// terminal, so its value is returned as is) (dgtlrift/cddlc#52).
const FLOAT_MARKING_TOKENIZER: &str = r#"/** cborg tokenizer that decodes every CBOR float as a `CborFloat`. */
class FloatMarkingTokenizer {
  private readonly inner: CborgTokenizer;
  // cborg's own defaults: a tokenizer given {} rejects integers beyond 2^53,
  // indefinite lengths and undefined (decode() fills them in only for its own).
  constructor(data: Uint8Array) {
    this.inner = new CborgTokenizer(data, { strict: false, allowIndefinite: true, allowUndefined: true, allowBigInt: true });
  }
  done(): boolean { return this.inner.done(); }
  pos(): number { return this.inner.pos(); }
  next(): CborgToken {
    const t = this.inner.next();
    return t.type === CborgType.float ? new CborgToken(CborgType.float, new CborFloat(t.value), t.encodedLength) : t;
  }
}"#;

/// Whether some enum has both an integer and a float variant, so decoding must
/// keep CBOR floats apart from integers.
fn module_needs_float_marking(module: &IrModule) -> bool {
    // A choice of an integer and a float anywhere (`value: int / float`): its
    // float alternative must stay a float (dgtlrift/cddlc#322).
    fn mixed(ty: &TypeRef) -> bool {
        match ty {
            TypeRef::Choice(cs) => {
                (cs.iter()
                    .any(|c| matches!(c, TypeRef::Primitive(Primitive::Uint | Primitive::Int)))
                    && cs
                        .iter()
                        .any(|c| matches!(c, TypeRef::Primitive(p) if is_float(p))))
                    || cs.iter().any(mixed)
            }
            TypeRef::Tagged(_, inner) => mixed(inner),
            _ => false,
        }
    }
    let member_choices = module.types.values().any(|def| match def {
        TypeDef::Struct(s) => {
            s.fields.iter().any(|f| mixed(&f.ty))
                || s.rest
                    .iter()
                    .chain(&s.more_rests)
                    .any(|r| mixed(&r.key_ty) || mixed(&r.val_ty))
        }
        TypeDef::Array(a) => mixed(&a.element),
        TypeDef::Map(m) => mixed(&m.key_ty) || mixed(&m.val_ty),
        TypeDef::Alias(a) => mixed(&a.ty),
        TypeDef::Enum(e) => e.variants.iter().any(|v| mixed(&v.ty)),
    });
    member_choices
        || module.types.values().any(|def| match def {
            TypeDef::Enum(e) => {
                let has = |f: &dyn Fn(&Primitive) -> bool| {
                    e.variants
                        .iter()
                        .any(|v| matches!(&v.ty, TypeRef::Primitive(p) if f(p)))
                };
                has(&|p| matches!(p, Primitive::Uint | Primitive::Int))
                    && has(&|p| {
                        matches!(
                            p,
                            Primitive::Float
                                | Primitive::Float16
                                | Primitive::Float32
                                | Primitive::Float64
                        )
                    })
            }
            _ => false,
        })
}

fn is_float(p: &Primitive) -> bool {
    matches!(
        p,
        Primitive::Float | Primitive::Float16 | Primitive::Float32 | Primitive::Float64
    )
}

/// Whether a map's other entries have text keys (a JSON-like object), rather
/// than integers or a choice (dgtlrift/cddlc#181).
fn rest_text(r: &cddlc_ir::MapRest) -> bool {
    match &r.key_ty {
        TypeRef::Primitive(Primitive::Tstr) => true,
        TypeRef::Primitive(_) => false,
        TypeRef::Named(n) => !REST_NON_TEXT.with(|set| set.borrow().contains(n.as_str())),
        _ => false,
    }
}

/// Whether constraints let an integer be only negative (`nint`).
fn negative_only(cs: &[Constraint]) -> bool {
    cs.iter()
        .any(|c| matches!(c, Constraint::ValueRangeInt { min: None, max: Some(m), .. } if *m < 0))
}

thread_local! {
    /// Named key types (`label`) of other entries that aren't text, for the
    /// module being generated (`cddlc_codegen::rest_keys_are_text`).
    static REST_NON_TEXT: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
}

/// A TypeScript test that `key` is one of the named members' keys, by type:
/// text `"a"`, or the integer `1` (a number, a bigint, or an enum holding one).
fn named_key_test(fields: &[cddlc_ir::FieldDef], key: &str) -> String {
    let texts: Vec<String> = fields
        .iter()
        .filter_map(|f| match &f.key {
            FieldKey::Text(t) => Some(lit(t)),
            _ => None,
        })
        .collect();
    let ints: Vec<String> = fields
        .iter()
        .filter_map(|f| match &f.key {
            FieldKey::Int(i) => Some(format!("{i}n")),
            FieldKey::Uint(u) => Some(format!("{u}n")),
            FieldKey::Text(_) => None,
        })
        .collect();
    format!(
        "$isKey({key}, [{}], [{}])",
        texts.join(", "),
        ints.join(", ")
    )
}

/// The named members' keys as an array literal for `.includes(key)`: `["a", "b"]`,
/// or `([] as string[])` for none, which TypeScript would type `never[]` and
/// reject `.includes(key)` on (dgtlrift/cddlc#328).
fn key_list(named: &[String]) -> String {
    if named.is_empty() {
        "([] as string[])".to_owned()
    } else {
        format!("[{}]", named.join(", "))
    }
}

// ── CBOR tags ─────────────────────────────────────────────────────────────────

/// cborg throws on any tag it has no decoder for, so each tag the module uses gets
/// one that wraps the tagged value in a `CborTagged`; decoders then unwrap it with
/// `expectTag`. Nested values are converted from the decoded tree (`fromCborX`)
/// and never re-encoded, so a `CborTagged` never has to be written back out.
const CBOR_TAG_HELPERS: &str = r#"/** A CBOR tag (major type 6) and the value it wraps, as decoded. */
export class CborTagged {
  constructor(readonly tag: number, readonly value: unknown) {}
}

function cborTagDecoders(tags: number[]): ((decode: () => unknown) => unknown)[] {
  // cborg >= 7 hands a tag decoder a function that decodes the tagged content.
  const decoders: ((decode: () => unknown) => unknown)[] = [];
  for (const tag of tags) decoders[tag] = (decode: () => unknown) => new CborTagged(tag, decode());
  // Any other tag (in an `any`, or a tag number given as a type) is kept too:
  // cborg throws on a tag it has no decoder for (dgtlrift/cddlc#137).
  return new Proxy(decoders, {
    get(target, prop, receiver) {
      if (typeof prop === "string" && /^[0-9]+$/.test(prop) && target[Number(prop)] === undefined) {
        const tag = Number(prop);
        return (decode: () => unknown) => new CborTagged(tag, decode());
      }
      return Reflect.get(target, prop, receiver);
    },
  });
}

/** An `any` member's value as CBOR: a decoded tag written back as that tag, in
 *  arrays too; anything else as cborg writes it (dgtlrift/cddlc#137). */
function encodeAnyInto(enc: CborEncoder, v: unknown): void {
  if (v instanceof CborTagged) {
    enc.tag(v.tag);
    encodeAnyInto(enc, v.value);
  } else if (Array.isArray(v)) {
    enc.startArray(v.length);
    for (const x of v) encodeAnyInto(enc, x);
    enc.endArray();
  } else {
    enc.writeBytes($encodeItem(v));
  }
}

/** One item as cborg writes it, but a float as a float: a marked one (`CborFloat`,
 *  in a map too) and -0, which cborg writes as integers. */
function $encodeItem(v: unknown): Uint8Array {
  if (v instanceof CborTagged) { const enc = new CborEncoder(); encodeAnyInto(enc, v); return enc.finish(); }
  if (v instanceof CborFloat) return $encodeFloat(v.value);
  if (Object.is(v, -0)) return $encodeFloat(-0);
  if (v instanceof Map) {
    const enc = new CborEncoder();
    enc.startMap(v.size);
    for (const [k, x] of v) { enc.writeBytes($encodeItem(k)); enc.writeBytes($encodeItem(x)); }
    return enc.finish();
  }
  if (v !== null && typeof v === "object" && Object.getPrototypeOf(v) === Object.prototype) {
    const entries = Object.entries(v as Record<string, unknown>);
    const enc = new CborEncoder();
    enc.startMap(entries.length);
    for (const [k, x] of entries) { enc.text(k); enc.writeBytes($encodeItem(x)); }
    return enc.finish();
  }
  if (Array.isArray(v)) {
    const enc = new CborEncoder();
    enc.startArray(v.length);
    for (const x of v) enc.writeBytes($encodeItem(x));
    return enc.finish();
  }
  return cborgEncode(v);
}

/** A value of a choice of named types, by the first alternative whose encoder
 *  takes it and whose decoder takes what that wrote back; else as it is. */
function $encodeChoice(v: unknown, alts: [(v: any) => Uint8Array, (b: Uint8Array) => unknown][]): Uint8Array {
  for (const [enc, dec] of alts) {
    try { const b = enc(v); dec(b); return b; } catch { /* next alternative */ }
  }
  return $encodeItem(v);
}

/** A float as the shortest CBOR float that holds it exactly. */
function $encodeFloat(x: number): Uint8Array {
  const enc = new CborEncoder();
  const half = new CborEncoder();
  half.float16(x);
  const h = half.finish();
  const bits = ((h[1] ?? 0) << 8) | (h[2] ?? 0);
  const e = (bits >> 10) & 0x1f, m = bits & 0x3ff, sign = bits & 0x8000 ? -1 : 1;
  const back = e === 0 ? sign * m * 2 ** -24 : e === 31 ? (m ? NaN : sign * Infinity) : sign * (1 + m / 1024) * 2 ** (e - 15);
  if (Object.is(back, x) || (Number.isNaN(back) && Number.isNaN(x))) return h;
  if (Math.fround(x) === x) enc.float32(x); else enc.float64(x);
  return enc.finish();
}

/** The value inside CBOR tag `tag`; throws if `v` is not that tag. */
function expectTag(v: unknown, tag: number, at: string): unknown {
  if (!(v instanceof CborTagged)) throw new Error(`${at}: expected CBOR tag ${tag}`);
  if (v.tag !== tag) throw new Error(`${at}: expected CBOR tag ${tag}, got tag ${v.tag}`);
  return v.value;
}"#;

/// Every CBOR tag number the module uses, on a type or inside a type reference.
fn module_tags(module: &IrModule) -> Vec<u64> {
    fn walk(ty: &TypeRef, out: &mut Vec<u64>) {
        match ty {
            TypeRef::Tagged(tag, inner) => {
                out.push(tag.0);
                walk(inner, out);
            }
            TypeRef::Choice(alts) => alts.iter().for_each(|t| walk(t, out)),
            TypeRef::Primitive(_) | TypeRef::Named(_) => {}
        }
    }
    let mut out = Vec::new();
    for (_, def) in &module.types {
        match def {
            TypeDef::Struct(s) => {
                out.extend(s.tagged.map(|t| t.0));
                s.fields.iter().for_each(|f| walk(&f.ty, &mut out));
            }
            TypeDef::Enum(e) => {
                out.extend(e.tagged.map(|t| t.0));
                e.variants.iter().for_each(|v| walk(&v.ty, &mut out));
            }
            TypeDef::Alias(a) => {
                out.extend(a.tagged.map(|t| t.0));
                walk(&a.ty, &mut out);
            }
            TypeDef::Array(a) => {
                out.extend(a.tagged.map(|t| t.0));
                walk(&a.element, &mut out);
            }
            TypeDef::Map(m) => {
                out.extend(m.tagged.map(|t| t.0));
                walk(&m.key_ty, &mut out);
                walk(&m.val_ty, &mut out);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Opens a CBOR decoder: `decodeX(data)` decodes the bytes and hands the value to
/// `fromCborX(raw)`, whose body the caller writes (and closes) next.
fn open_cbor_decoder(w: &mut IndentWriter, name: &str, type_name: &str) {
    let dname = decode_fn_name(name);
    let from = from_cbor_fn_name(name);
    w.line(&format!(
        "export function {dname}(data: Uint8Array): {type_name} {{"
    ));
    w.indent();
    // A DecodeError says where and why (dgtlrift/cddlc#164).
    w.line(&format!("return $decode(data, {from});"));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Converts an already-decoded CBOR value to a `{type_name}`; `at` is its path. */"
    ));
    w.line(&format!(
        "export function {from}(raw: unknown, at: string = \"$\"): {type_name} {{"
    ));
    w.indent();
}

/// The CBOR value under a type's own tag, or the value itself if it has none.
fn untag_expr(tag: Option<cddlc_ir::CborTag>, type_name: &str) -> String {
    match tag {
        Some(t) => {
            let _ = type_name;
            format!("$tag(raw, {}, at)", t.0)
        }
        None => "raw".into(),
    }
}

// ── Source file ───────────────────────────────────────────────────────────────

fn emit_source(module: &IrModule, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(2);

    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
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
    if opts.is_json() {
        // JSON is a Node.js/browser built-in — no imports needed
    } else {
        if module_needs_float_marking(module) {
            w.line("import { encode as cborgEncode, decode as cborgDecode, Tokenizer as CborgTokenizer, Token as CborgToken, Type as CborgType } from 'cborg';");
        } else {
            w.line("import { encode as cborgEncode, decode as cborgDecode } from 'cborg';");
        }
        w.blank();
        // dCBOR: the encoder sorts every map's entries (dgtlrift/cddlc#506).
        w.line(&format!("const $DCBOR = {};", opts.dcbor));
        w.blank();
        // Emit a self-contained streaming CBOR encoder — cborg v4 has no Encoder class.
        for line in CBOR_ENCODER_CLASS.lines() {
            if line.is_empty() {
                w.blank();
            } else {
                w.line(line);
            }
        }
    }
    w.blank();

    // Validation error class
    w.line("/** Thrown when a decoded value fails a CDDL constraint. */");
    w.line("export class ValidationError extends Error {");
    w.indent();
    w.line("constructor(");
    w.indent();
    w.line("public readonly field: string,");
    w.line("message: string,");
    w.dedent();
    w.line(") {");
    w.indent();
    w.line("super(`Validation failed for '${field}': ${message}`);");
    w.line("this.name = 'ValidationError';");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");

    if module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if cddlc_codegen::record_backtracks(s)))
    {
        w.blank();
        for line in MATCH_HELPER.lines() {
            if line.is_empty() {
                w.blank();
            } else {
                w.line(line);
            }
        }
    }

    if cddlc_codegen::module_uses_bits(module) {
        // `.bits` (dgtlrift/cddlc#107), on an integer or a byte string.
        w.blank();
        w.line("/** `.bits`: only the bits `m` has set may be set (bit n is bit n % 8 of byte n / 8). */");
        w.line(
            "function cddlBitsOk(v: bigint | number | Uint8Array, m: readonly number[]): boolean {",
        );
        w.indent();
        w.line("if (v instanceof Uint8Array) return v.every((b, i) => (b & ~(m[i] ?? 0)) === 0);");
        w.line("if (typeof v !== 'bigint' && !Number.isInteger(v)) return false;");
        w.line("let x = BigInt(v);");
        w.line("for (let n = 0; x > 0n; n++, x >>= 1n) {");
        w.indent();
        w.line("if ((x & 1n) === 1n && (((m[n >> 3] ?? 0) >> (n & 7)) & 1) === 0) return false;");
        w.dedent();
        w.line("}");
        w.line("return true;");
        w.dedent();
        w.line("}");
    }

    if !opts.is_json() {
        w.blank();
        for line in CBOR_TAG_HELPERS.lines() {
            w.line(line);
        }
        w.blank();
        let tags = module_tags(module);
        w.line("/** cborg decode options: each CBOR tag this module uses decodes to a `CborTagged`. */");
        w.line("const CBOR_DECODE_OPTIONS = { tags: cborTagDecoders([");
        w.indent();
        for t in &tags {
            w.line(&format!("{t},"));
        }
        w.dedent();
        // A map with integer keys (`1 => tstr`) needs cborg's `useMaps`; the
        // decoded Maps become objects whose keys are the keys' text, which is
        // how the generated code reads them, as in JSON (dgtlrift/cddlc#176).
        // An `any` may hold a map with integer keys too (dgtlrift/cddlc#178).
        let int_keys = cddlc_codegen::module_uses_any(module)
            || module
                .types
                .values()
                .any(|d| matches!(d, TypeDef::Struct(s) if cddlc_codegen::has_int_keys(s)))
            // Other entries keyed by integers (dgtlrift/cddlc#181).
            || cddlc_codegen::map_with_non_text_rest(module).is_some()
            // A table keyed by integers (RFC 9594's `&(error-id: 0) => int`).
            || module.types.values().any(|d| {
                matches!(d, TypeDef::Map(m) if cddlc_codegen::key_is_integer(&m.key_ty, module))
            })
            // Several members with computed keys take entries in wire order,
            // which only the decoded Maps keep (dgtlrift/cddlc#136).
            || module
                .types
                .values()
                .any(|d| matches!(d, TypeDef::Struct(s) if !s.more_rests.is_empty()));
        if int_keys {
            w.line("]), useMaps: true };");
        } else {
            w.line("]) };");
        }
        w.blank();
        // Always: $entries reads it (dgtlrift/cddlc#181).
        w.line(
            "/** A map's entries with their keys as decoded (`1` and `\"1\"` apart), on the object",
        );
        w.line(
            " *  cddlcObjects makes of it: a map's other entries keyed by integers read them. */",
        );
        w.line("const CDDLC_ENTRIES = Symbol(\"cddlc entries\");");
        w.blank();
        if int_keys {
            w.line("/** A decoded value with each Map an object keyed by its keys' text (`1` is `\"1\"`). */");
            w.line("function cddlcObjects(v: unknown): unknown {");
            w.line("  if (v instanceof Map) {");
            w.line("    const o: Record<string, unknown> = {};");
            w.line("    const entries: [unknown, unknown][] = [];");
            w.line("    for (const [k, x] of v) { const c = cddlcObjects(x); o[String(k)] = c; entries.push([k, c]); }");
            w.line("    Object.defineProperty(o, CDDLC_ENTRIES, { value: entries });");
            w.line("    return o;");
            w.line("  }");
            w.line("  if (Array.isArray(v)) return v.map(cddlcObjects);");
            w.line("  if (v instanceof CborTagged) return new CborTagged(v.tag, cddlcObjects(v.value));");
            w.line("  return v;");
            w.line("}");
            w.blank();
        }
        for line in CBOR_FLOAT_HELPER.lines() {
            w.line(line);
        }
        w.blank();
        if module_needs_float_marking(module) {
            for line in FLOAT_MARKING_TOKENIZER.lines() {
                w.line(line);
            }
            w.blank();
            w.line("/** Decode options for one buffer: floats come back as `CborFloat` (see above). */");
            w.line("function cborDecodeOptions(data: Uint8Array) {");
            w.indent();
            w.line(
                "return { ...CBOR_DECODE_OPTIONS, tokenizer: new FloatMarkingTokenizer(data) };",
            );
            w.dedent();
            w.line("}");
        } else {
            w.line("function cborDecodeOptions(_data: Uint8Array) {");
            w.indent();
            w.line("return CBOR_DECODE_OPTIONS;");
            w.dedent();
            w.line("}");
        }
        w.blank();
        w.line("/** Decodes one CBOR item as the generated converters read it. */");
        w.line("function decodeCbor(data: Uint8Array): unknown {");
        if int_keys {
            w.line("  return cddlcObjects(cborgDecode(data, cborDecodeOptions(data)));");
        } else {
            w.line("  return cborgDecode(data, cborDecodeOptions(data));");
        }
        w.line("}");
        w.blank();
        // Type checks with paths, and the offset of the item a path names
        // (dgtlrift/cddlc#164).
        for line in CBOR_DECODE_HELPERS.lines() {
            if line.is_empty() {
                w.blank();
            } else {
                w.line(line);
            }
        }
    }

    if module_has_bool_literal(module) {
        w.blank();
        for line in BOOL_LITERAL_HELPER.lines() {
            w.line(line);
        }
    }

    // JSON base64url helpers
    if opts.is_json() {
        w.blank();
        // Portable base64url (RFC 4648 section 5, no padding): no Node.js `Buffer`, so the
        // module runs in browsers too.
        for line in BASE64URL_HELPERS.lines() {
            if line.is_empty() {
                w.blank();
            } else {
                w.line(line);
            }
        }
        w.blank();
        // Decoders check primitive types instead of converting them (issue #2).
        for line in JSON_CHECK_HELPERS.lines() {
            if line.is_empty() {
                w.blank();
            } else {
                w.line(line);
            }
        }
    }

    w.blank();

    // Emit each type
    for (_, def) in &module.types {
        emit_type(&mut w, def, module, opts);
        w.blank();
    }

    w.finish()
}

fn emit_type(w: &mut IndentWriter, def: &TypeDef, module: &IrModule, opts: &CodegenOptions) {
    match def {
        TypeDef::Struct(s) => emit_struct(w, s, module, opts),
        TypeDef::Enum(e) => emit_enum(w, e, opts),
        TypeDef::Array(a) => emit_array(w, a, flat_width(a, module), opts),
        TypeDef::Alias(a) => emit_alias(w, a, opts),
        TypeDef::Map(m) => emit_map(w, m, module, opts),
    }
}

// ── Interface + encode/decode ─────────────────────────────────────────────────

/// The names a map with several computed members gets for walking its other
/// entries in wire order (dgtlrift/cddlc#136): the entry and member-and-key
/// types, the order property and the function; each with a `Cddlc` / `cddlc_`
/// prefix if the schema takes it.
struct WireOrderNames {
    entry: String,
    key: String,
    prop: String,
    func: String,
}

fn wire_order_names(s: &StructDef, module: &IrModule) -> WireOrderNames {
    let base = to_pascal_case(&s.name);
    let type_taken = |n: &str| module.types.keys().any(|t| to_pascal_case(t) == n);
    let prop_taken = |n: &str| {
        s.fields
            .iter()
            .map(|f| to_snake_case(&f.name))
            .chain(
                s.rest
                    .iter()
                    .chain(&s.more_rests)
                    .map(|r| to_snake_case(&r.name)),
            )
            .any(|p| p == n)
    };
    let ty = |n: String| {
        if type_taken(&n) {
            format!("Cddlc{n}")
        } else {
            n
        }
    };
    let mut func = format!("{base}Others");
    func.replace_range(..1, &func[..1].to_lowercase());
    WireOrderNames {
        entry: ty(format!("{base}Other")),
        key: ty(format!("{base}OtherKey")),
        prop: if prop_taken("other_order") {
            "cddlc_other_order".into()
        } else {
            "other_order".into()
        },
        func,
    }
}

/// The TypeScript type of a computed member's keys.
fn rest_key_ts(r: &cddlc_ir::MapRest, opts: &CodegenOptions) -> String {
    if rest_text(r) {
        "string".to_owned()
    } else {
        ts_typeref(&r.key_ty, opts)
    }
}

/// A map with several computed members' types and function for walking its
/// other entries in wire order, with the member each went to (dgtlrift/cddlc#136).
fn emit_wire_order(w: &mut IndentWriter, s: &StructDef, n: &WireOrderNames, opts: &CodegenOptions) {
    let iname = to_pascal_case(&s.name);
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    w.blank();
    w.line(&format!(
        "/** An other entry of {iname}: the computed member it went to, its key and its value. */"
    ));
    w.line(&format!("export type {} =", n.entry));
    w.indent();
    for r in &rests {
        w.line(&format!(
            "| {{ readonly member: {}; readonly key: {}; readonly value: {} }}",
            lit(&to_snake_case(&r.name)),
            rest_key_ts(r, opts),
            ts_typeref(&r.val_ty, opts)
        ));
    }
    w.dedent();
    w.line(";");
    w.blank();
    w.line(&format!(
        "/** A computed member of {iname} and the key of an entry it took. */"
    ));
    w.line(&format!("export type {} =", n.key));
    w.indent();
    for r in &rests {
        w.line(&format!(
            "| {{ readonly member: {}; readonly key: {} }}",
            lit(&to_snake_case(&r.name)),
            rest_key_ts(r, opts)
        ));
    }
    w.dedent();
    w.line(";");
    w.blank();
    w.line("/**");
    w.line(&format!(
        " * The other entries of a {iname} in the order they were decoded, with the"
    ));
    w.line(" * computed member each went to; then those added since, each member's in turn.");
    w.line(" */");
    w.line(&format!(
        "export function {}(val: {iname}): {}[] {{",
        n.func, n.entry
    ));
    w.indent();
    w.line(&format!("const out: {}[] = [];", n.entry));
    for (i, r) in rests.iter().enumerate() {
        w.line(&format!(
            "const seen_{i} = new Set<{}>();",
            rest_key_ts(r, opts)
        ));
    }
    w.line(&format!("for (const o of val.{} ?? []) {{", n.prop));
    w.indent();
    w.line("switch (o.member) {");
    w.indent();
    for (i, r) in rests.iter().enumerate() {
        let p = to_snake_case(&r.name);
        w.line(&format!("case {}:", lit(&p)));
        w.indent();
        w.line(&format!(
            "if (!seen_{i}.has(o.key) && val.{p}.has(o.key)) {{"
        ));
        w.line(&format!("    seen_{i}.add(o.key);"));
        w.line(&format!(
            "    out.push({{ member: o.member, key: o.key, value: val.{p}.get(o.key)! }});"
        ));
        w.line("}");
        w.line("break;");
        w.dedent();
    }
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    for (i, r) in rests.iter().enumerate() {
        let p = to_snake_case(&r.name);
        w.line(&format!("for (const [key, value] of val.{p}) {{"));
        w.line(&format!(
            "    if (!seen_{i}.has(key)) out.push({{ member: {}, key, value }});",
            lit(&p)
        ));
        w.line("}");
    }
    w.line("return out;");
    w.dedent();
    w.line("}");
}

fn emit_struct(w: &mut IndentWriter, s: &StructDef, module: &IrModule, opts: &CodegenOptions) {
    let iname = to_pascal_case(&s.name);
    let fname = encode_fn_name(&s.name);
    let dname = decode_fn_name(&s.name);

    cddlc_codegen::emit_doc_lines(
        w,
        s.doc.as_deref(),
        cddlc_codegen::DocStyle::Block { open: "/**" },
    );
    if s.deprecated {
        w.line("/** @deprecated */");
    }

    // Interface
    w.line(&format!("export interface {iname} {{"));
    w.indent();
    for f in &s.fields {
        cddlc_codegen::emit_doc_lines(
            w,
            f.doc.as_deref(),
            cddlc_codegen::DocStyle::Block { open: "/**" },
        );
        let opt = if matches!(f.occurrence, Occurrence::Optional) {
            "?"
        } else {
            ""
        };
        let ty = ts_struct_field_type(f, opts);
        let prop = to_snake_case(&f.name);
        w.line(&format!("readonly {prop}{opt}: {ty};"));
    }
    // The map's other entries (dgtlrift/cddlc#82): each computed member's
    // (dgtlrift/cddlc#136).
    for r in s.rest.iter().chain(&s.more_rests) {
        w.line("/** The map's other entries. */");
        let key = if rest_text(r) {
            "string".to_owned()
        } else {
            ts_typeref(&r.key_ty, opts)
        };
        w.line(&format!(
            "readonly {}: ReadonlyMap<{key}, {}>;",
            to_snake_case(&r.name),
            ts_typeref(&r.val_ty, opts)
        ));
    }
    let wire = (!s.more_rests.is_empty()).then(|| wire_order_names(s, module));
    if let Some(n) = &wire {
        w.line("/**");
        w.line(&format!(
            " * The order the other entries were decoded in; see `{}`. Not enumerable, so",
            n.func
        ));
        w.line(" * it takes no part in comparisons.");
        w.line(" */");
        w.line(&format!("readonly {}?: ReadonlyArray<{}>;", n.prop, n.key));
    }
    w.dedent();
    w.line("}");
    w.blank();

    if s.encoding == cddlc_ir::StructEncoding::Array {
        emit_record_codec(w, s, &iname, &fname, &dname, opts);
    } else if opts.is_json() {
        emit_struct_encode_json(w, s, &iname, &fname, opts);
        w.blank();
        emit_struct_decode_json(w, s, &iname, &dname, wire.as_ref(), opts);
    } else {
        emit_struct_encode_cbor(w, s, &iname, &fname, opts);
        w.blank();
        emit_struct_decode_cbor(w, s, &iname, wire.as_ref(), opts);
    }
    if let Some(n) = &wire {
        emit_wire_order(w, s, n, opts);
    }
}

/// A record's encoder and decoder (RFC 8610 §3.4): an array of the members'
/// values, in order. Optional members come last: those present are written up
/// to the first absent one, and one set after an absent one is an error.
/// Writes a map member's key: its text, or an integer key as an integer
/// (dgtlrift/cddlc#176).
fn ts_key_write(key: &cddlc_ir::FieldKey) -> String {
    match key {
        cddlc_ir::FieldKey::Text(t) => format!("enc.text({:?});", t.as_str()),
        cddlc_ir::FieldKey::Uint(n) => format!("enc.uint({n}n);"),
        cddlc_ir::FieldKey::Int(n) if *n >= 0 => format!("enc.uint({n}n);"),
        cddlc_ir::FieldKey::Int(n) => format!("enc.int({n}n);"),
    }
}

/// `$match`: which items of a record each member takes, when the array's
/// length doesn't say (dgtlrift/cddlc#134). It follows
/// `cddlc_ir::match_record` step for step.
const MATCH_HELPER: &str = r#"/**
 * Which items of a record each member takes, when the array's length doesn't
 * say (dgtlrift/cddlc#134): in order, greedily, with backtracking, as CDDL
 * matches a group. `bounds`: each member's fewest and most items (null: no
 * most). `fit(m, i)`: whether item `i` decodes as member `m`. Returns each
 * member's count, or null and the furthest item no member takes (`n` when
 * there are too few).
 */
function $match(
  bounds: ReadonlyArray<readonly [number, number | null]>,
  n: number,
  fit: (m: number, i: number) => boolean,
): [number[] | null, number] {
  if (n < bounds.reduce((t, b) => t + b[0], 0)) return [null, n];
  const memo = new Map<string, boolean>();
  const fits = (m: number, i: number): boolean => {
    const key = `${m},${i}`;
    let v = memo.get(key);
    if (v === undefined) {
      v = fit(m, i);
      memo.set(key, v);
    }
    return v;
  };
  const counts = bounds.map(() => 0);
  let stuck = 0;
  const step = (m: number, i: number): boolean => {
    if (m === bounds.length) {
      if (i === n) return true;
      stuck = Math.max(stuck, i);
      return false;
    }
    const [lo, hi] = bounds[m]!;
    const after = bounds.slice(m + 1).reduce((t, b) => t + b[0], 0);
    const room = n - i - after;
    const cap = hi === null ? room : Math.min(hi, room);
    let run = 0;
    while (run < cap && fits(m, i + run)) run++;
    if (run < lo) {
      stuck = Math.max(stuck, i + run);
      return false;
    }
    for (let k = run; k >= lo; k--) {
      counts[m] = k;
      if (step(m + 1, i + k)) return true;
    }
    return false;
  };
  return step(0, 0) ? [counts, n] : [null, stuck];
}"#;

/// A record matched by type (dgtlrift/cddlc#134): the members' items in
/// order, each repeated member's inline; read with `$match`, an item fitting a
/// member when it converts to the member's type and meets its controls.
fn emit_record_codec_matched(
    w: &mut IndentWriter,
    s: &StructDef,
    iname: &str,
    fname: &str,
    dname: &str,
    opts: &CodegenOptions,
) {
    w.line(&format!(
        "export function {fname}(val: {iname}): Uint8Array {{"
    ));
    w.indent();
    for f in s.fields.iter().filter(|f| f.occurrence.is_repeated()) {
        emit_ts_repeat_check(
            w,
            iname,
            f,
            &format!("val.{}.length", to_snake_case(&f.name)),
        );
    }
    if opts.is_json() {
        w.line("const items: unknown[] = [];");
        for f in &s.fields {
            let prop = to_snake_case(&f.name);
            if f.occurrence.is_repeated() {
                w.line(&format!(
                    "for (const x of val.{prop}) items.push({});",
                    ts_json_encode_expr(&f.ty, "x", opts)
                ));
            } else if f.occurrence.is_required() {
                w.line(&format!(
                    "items.push({});",
                    ts_json_encode_expr(&f.ty, &format!("val.{prop}"), opts)
                ));
            } else {
                w.line(&format!(
                    "if (val.{prop} !== undefined) items.push({});",
                    ts_json_encode_expr(&f.ty, &format!("val.{prop}"), opts)
                ));
            }
        }
        w.line("return new TextEncoder().encode(JSON.stringify(items));");
    } else {
        let required = s
            .fields
            .iter()
            .filter(|f| f.occurrence.is_required())
            .count();
        w.line(&format!("let len = {required};"));
        for f in &s.fields {
            let prop = to_snake_case(&f.name);
            if f.occurrence.is_repeated() {
                w.line(&format!("len += val.{prop}.length;"));
            } else if !f.occurrence.is_required() {
                w.line(&format!("if (val.{prop} !== undefined) len += 1;"));
            }
        }
        w.line("const enc = new CborEncoder();");
        if let Some(tag) = s.tagged {
            w.line(&format!("enc.tag({});", tag.0));
        }
        w.line("enc.startArray(len);");
        for f in &s.fields {
            let prop = to_snake_case(&f.name);
            let expr = format!("val.{prop}");
            if f.occurrence.is_repeated() {
                w.line(&format!("for (const x of {expr}) {{"));
                w.indent();
                emit_ts_encode_primitive_or_named(w, &f.ty, "x", opts);
                w.dedent();
                w.line("}");
            } else if f.occurrence.is_required() {
                emit_ts_encode_value(w, &f.ty, &expr, &f.occurrence, opts);
            } else {
                w.line(&format!("if ({expr} !== undefined) {{"));
                w.indent();
                emit_ts_encode_primitive_or_named(w, &f.ty, &expr, opts);
                w.dedent();
                w.line("}");
            }
        }
        w.line("enc.endArray();");
        w.line("return enc.finish();");
    }
    w.dedent();
    w.line("}");
    w.blank();

    if opts.is_json() {
        w.line(&format!(
            "export function {dname}(data: Uint8Array): {iname} {{"
        ));
        w.indent();
        w.line("const rec: unknown = JSON.parse(new TextDecoder().decode(data));");
    } else {
        open_cbor_decoder(w, &s.name, iname);
        w.line(&format!(
            "const rec: unknown = {};",
            untag_expr(s.tagged, iname)
        ));
    }
    let fail = |w: &mut IndentWriter, at: &str, expected: &str, found: &str| {
        if opts.is_json() {
            w.line(&format!(
                "throw new Error({});",
                lit(&format!("{iname}: expected {expected}"))
            ));
            let _ = (at, found);
        } else {
            w.line(&format!(
                "throw new DecodeError({at}, {}, $diag({found}));",
                lit(expected)
            ));
        }
    };
    w.line("if (!Array.isArray(rec)) {");
    w.indent();
    fail(w, "at", &format!("an array ({iname})"), "rec");
    w.dedent();
    w.line("}");
    w.line("const a = rec as unknown[];");
    let conv_of = |f: &cddlc_ir::FieldDef, item: &str, at: &str| {
        let c = if opts.is_json() {
            ts_json_decode_expr(&f.ty, item, &f.name, opts)
        } else {
            ts_convert_expr(&f.ty, item, at, opts)
        };
        pin_bool_literal(f, c)
    };
    // Whether item i converts to member m's type and meets its controls.
    w.line("const fit = (m: number, i: number): boolean => {");
    w.indent();
    if !opts.is_json() {
        w.line("const item_at = at + \"[\" + i + \"]\";");
    }
    w.line("try {");
    w.indent();
    w.line("switch (m) {");
    w.indent();
    for (k, f) in s.fields.iter().enumerate() {
        w.line(&format!("case {k}: {{"));
        w.indent();
        w.line(&format!("const v = {};", conv_of(f, "a[i]", "item_at")));
        let at = (!opts.is_json()).then_some("item_at");
        emit_ts_validation(w, &f.constraints, "v", &f.name, opts.is_json(), at);
        w.line("void v;");
        w.line("break;");
        w.dedent();
        w.line("}");
    }
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("} catch {");
    w.line("  return false;");
    w.line("}");
    w.line("return true;");
    w.dedent();
    w.line("};");
    let bounds: Vec<String> = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|(min, max)| match max {
            Some(x) => format!("[{min}, {x}]"),
            None => format!("[{min}, null]"),
        })
        .collect();
    w.line(&format!(
        "const [counts, stuck] = $match([{}], a.length, fit);",
        bounds.join(", ")
    ));
    w.line("if (counts === null) {");
    w.indent();
    let need: u64 = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|b| b.0)
        .sum();
    w.line("if (stuck >= a.length) {");
    w.indent();
    fail(w, "at", &format!("at least {need} items ({iname})"), "rec");
    w.dedent();
    w.line("}");
    fail(
        w,
        "at + \"[\" + stuck + \"]\"",
        &format!("an item a member of {iname} takes"),
        "a[stuck]",
    );
    w.dedent();
    w.line("}");
    w.line("let i = 0;");
    for (k, f) in s.fields.iter().enumerate() {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        let ty = ts_struct_field_type(f, opts);
        let item_at = "at + \"[\" + i + \"]\"";
        let conv = conv_of(f, "a[i]", item_at);
        let at = (!opts.is_json()).then_some(item_at);
        if f.occurrence.is_repeated() {
            // Built here, so not `readonly` yet.
            let mutable = match ty.strip_prefix("ReadonlyArray<") {
                Some(rest) => format!("Array<{rest}"),
                None => ty.trim_start_matches("readonly ").to_owned(),
            };
            w.line(&format!("const {local}: {mutable} = [];"));
            w.line(&format!("for (let j = 0; j < counts[{k}]!; j++) {{"));
            w.indent();
            w.line(&format!("const x = {conv};"));
            emit_ts_validation(w, &f.constraints, "x", &f.name, opts.is_json(), at);
            w.line(&format!("{local}.push(x);"));
            w.line("i++;");
            w.dedent();
            w.line("}");
        } else if f.occurrence.is_required() {
            w.line(&format!("const {local}: {ty} = {conv};"));
            emit_ts_validation(w, &f.constraints, &local, &f.name, opts.is_json(), at);
            w.line("i++;");
        } else {
            w.line(&format!("let {local}: {ty} | undefined;"));
            w.line(&format!("if (counts[{k}] === 1) {{"));
            w.indent();
            w.line(&format!("{local} = {conv};"));
            emit_ts_validation(w, &f.constraints, &local, &f.name, opts.is_json(), at);
            w.line("i++;");
            w.dedent();
            w.line("}");
        }
    }
    w.line("return {");
    w.indent();
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        if f.occurrence.is_required() || f.occurrence.is_repeated() {
            w.line(&format!("{prop}: {local},"));
        } else {
            w.line(&format!(
                "...({local} !== undefined ? {{ {prop}: {local} }} : {{}}),"
            ));
        }
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
}

fn emit_record_codec(
    w: &mut IndentWriter,
    s: &StructDef,
    iname: &str,
    fname: &str,
    dname: &str,
    opts: &CodegenOptions,
) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_codec_matched(w, s, iname, fname, dname, opts);
        return;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        emit_record_codec_repeated(w, s, ri, iname, fname, dname, opts);
        return;
    }
    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    let total = s.fields.len();
    let want = if required == total {
        required.to_string()
    } else {
        format!("{required} to {total}")
    };
    // One optional member before required ones: present when the array holds
    // every member; those after it move down one when it's absent
    // (dgtlrift/cddlc#134).
    let before = cddlc_codegen::record_optionals_before(s);

    // The number of members written, checking optional ones are present in order.
    let emit_len = |w: &mut IndentWriter| {
        w.line(&format!("let len = {required};"));
        let optional: Vec<_> = s
            .fields
            .iter()
            .filter(|f| !f.occurrence.is_required())
            .collect();
        if !optional.is_empty() {
            w.line("let gap = false;");
            for f in optional {
                let prop = to_snake_case(&f.name);
                w.line(&format!("if (val.{prop} !== undefined) {{"));
                w.indent();
                w.line(&format!(
                    "if (gap) throw new Error({:?});",
                    format!(
                        "{iname}.{}: set, but an optional member before it isn't",
                        f.name
                    )
                ));
                w.line("len += 1;");
                w.dedent();
                w.line("} else {");
                w.line("  gap = true;");
                w.line("}");
            }
        }
    };

    w.line(&format!(
        "export function {fname}(val: {iname}): Uint8Array {{"
    ));
    w.indent();
    emit_len(w);
    if opts.is_json() {
        w.line("const items: unknown[] = [];");
        for f in &s.fields {
            let prop = to_snake_case(&f.name);
            let expr = ts_json_encode_expr(&f.ty, &format!("val.{prop}"), opts);
            if f.occurrence.is_required() {
                w.line(&format!("items.push({expr});"));
            } else if before.is_some() {
                // Optional members before required ones (dgtlrift/cddlc#134).
                w.line(&format!(
                    "if (val.{prop} !== undefined) items.push({expr});"
                ));
            } else {
                // Set when `len` counts it, which TypeScript can't see: the
                // `!` says so (RFC 9164's `?ip-zone-identifier`).
                let expr = ts_json_encode_expr(&f.ty, &format!("val.{prop}!"), opts);
                w.line(&format!("if (items.length < len) items.push({expr});"));
            }
        }
        w.line("return new TextEncoder().encode(JSON.stringify(items));");
    } else {
        w.line("const enc = new CborEncoder();");
        if let Some(tag) = s.tagged {
            w.line(&format!("enc.tag({});", tag.0));
        }
        w.line("enc.startArray(len);");
        for (i, f) in s.fields.iter().enumerate() {
            let prop = to_snake_case(&f.name);
            let expr = format!("val.{prop}");
            if f.occurrence.is_required() {
                emit_ts_encode_value(w, &f.ty, &expr, &f.occurrence, opts);
            } else {
                w.line(&format!("if (len > {i} && {expr} !== undefined) {{"));
                w.indent();
                emit_ts_encode_primitive_or_named(w, &f.ty, &expr, opts);
                w.dedent();
                w.line("}");
            }
        }
        w.line("enc.endArray();");
        w.line("return enc.finish();");
    }
    w.dedent();
    w.line("}");
    w.blank();

    if opts.is_json() {
        w.line(&format!(
            "export function {dname}(data: Uint8Array): {iname} {{"
        ));
        w.indent();
        w.line("const rec: unknown = JSON.parse(new TextDecoder().decode(data));");
    } else {
        open_cbor_decoder(w, &s.name, iname);
        w.line(&format!(
            "const rec: unknown = {};",
            untag_expr(s.tagged, iname)
        ));
    }
    w.line("if (!Array.isArray(rec)) {");
    if opts.is_json() {
        w.line(&format!(
            "  throw new Error({:?});",
            format!("{iname}: expected an array")
        ));
    } else {
        w.line(&format!(
            "  throw new DecodeError(at, {}, $diag(rec));",
            lit(&format!("an array ({iname})"))
        ));
    }
    w.line("}");
    w.line("const a = rec as unknown[];");
    w.line(&format!(
        "if (a.length < {required} || a.length > {total}) {{"
    ));
    if opts.is_json() {
        w.line(&format!(
            "  throw new Error(`{iname}: expected {want} items, got ${{a.length}}`);"
        ));
    } else {
        w.line(&format!(
            "  throw new DecodeError(at, {}, $diag(rec));",
            lit(&format!("{want} items ({iname})"))
        ));
    }
    w.line("}");
    for (i, f) in s.fields.iter().enumerate() {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        let ty = ts_struct_field_type(f, opts);
        let item = match &before {
            Some(b) if b[i] > 0 => {
                let x = required + b[i];
                format!("a[a.length >= {x} ? {i} : {i} - ({x} - a.length)]")
            }
            _ => format!("a[{i}]"),
        };
        let item_at = at_index(&item);
        let conv = if opts.is_json() {
            ts_json_decode_expr(&f.ty, &item, &f.name, opts)
        } else {
            ts_convert_expr(&f.ty, &item, &item_at, opts)
        };
        let conv = pin_bool_literal(f, conv);
        if f.occurrence.is_required() {
            w.line(&format!("const {local}: {ty} = {conv};"));
            let at = (!opts.is_json()).then_some(item_at.as_str());
            emit_ts_validation(w, &f.constraints, &local, &f.name, opts.is_json(), at);
        } else {
            let present = match &before {
                Some(b) => format!("a.length > {}", required + b[i]),
                None => format!("a.length > {i}"),
            };
            w.line(&format!(
                "const {local}: {ty} | undefined = {present} ? {conv} : undefined;"
            ));
        }
    }
    w.line("return {");
    w.indent();
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        if f.occurrence.is_required() {
            w.line(&format!("{prop}: {local},"));
        } else {
            w.line(&format!(
                "...({local} !== undefined ? {{ {prop}: {local} }} : {{}}),"
            ));
        }
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
}

/// Throws unless a repeated member's item count, `n`, is within its bounds
/// (dgtlrift/cddlc#134).
fn emit_ts_repeat_check(w: &mut IndentWriter, iname: &str, f: &cddlc_ir::FieldDef, n: &str) {
    let (min, max) = cddlc_codegen::repeat_bounds(&f.occurrence);
    // `typeof DecodeError`: the CBOR decoders' error, where there is one.
    if min > 0 {
        w.line(&format!(
            "if ({n} < {min}) throw new Error({:?});",
            format!("{iname}.{}: needs at least {min} items", f.name)
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if ({n} > {max}) throw new Error({:?});",
            format!("{iname}.{}: has more than {max} items", f.name)
        ));
    }
}

/// Throws unless `n` items or entries of an array or a map are within
/// `occ`'s bounds (`{ + tstr => tstr }`, dgtlrift/cddlc#505): a `DecodeError`
/// at `at` with what `raw` holds when CBOR's decoder has one.
fn emit_ts_count_check(
    w: &mut IndentWriter,
    occ: &cddlc_ir::Occurrence,
    n: &str,
    type_name: &str,
    of: &str,
    raw: Option<&str>,
) {
    let (min, max) = cddlc_codegen::repeat_bounds(occ);
    let mut conds = Vec::new();
    if min > 0 {
        conds.push((
            format!("{n} < {min}"),
            format!("at least {min} {of} ({type_name})"),
        ));
    }
    if let Some(max) = max {
        conds.push((
            format!("{n} > {max}"),
            format!("at most {max} {of} ({type_name})"),
        ));
    }
    for (cond, msg) in conds {
        match raw {
            Some(raw) => w.line(&format!(
                "if ({cond}) throw new DecodeError(at, {}, $diag({raw}));",
                lit(&msg)
            )),
            None => w.line(&format!(
                "if ({cond}) throw new Error({});",
                lit(&format!("{type_name}: {msg}"))
            )),
        }
    }
}

/// A record with a repeated member (`[primary, * extension, payload]`): the
/// member's items go inline, and the array's length says how many there are
/// (dgtlrift/cddlc#134).
fn emit_record_codec_repeated(
    w: &mut IndentWriter,
    s: &StructDef,
    ri: usize,
    iname: &str,
    fname: &str,
    dname: &str,
    opts: &CodegenOptions,
) {
    let rf = &s.fields[ri];
    let rprop = to_snake_case(&rf.name);
    let fixed = s.fields.len() - 1;
    w.line(&format!(
        "export function {fname}(val: {iname}): Uint8Array {{"
    ));
    w.indent();
    emit_ts_repeat_check(w, iname, rf, &format!("val.{rprop}.length"));
    if opts.is_json() {
        w.line("const items: unknown[] = [];");
        for f in &s.fields {
            let prop = to_snake_case(&f.name);
            if f.occurrence.is_repeated() {
                w.line(&format!(
                    "for (const x of val.{prop}) items.push({});",
                    ts_json_encode_expr(&f.ty, "x", opts)
                ));
            } else {
                w.line(&format!(
                    "items.push({});",
                    ts_json_encode_expr(&f.ty, &format!("val.{prop}"), opts)
                ));
            }
        }
        w.line("return new TextEncoder().encode(JSON.stringify(items));");
    } else {
        w.line("const enc = new CborEncoder();");
        if let Some(tag) = s.tagged {
            w.line(&format!("enc.tag({});", tag.0));
        }
        w.line(&format!("enc.startArray({fixed} + val.{rprop}.length);"));
        for f in &s.fields {
            let prop = to_snake_case(&f.name);
            if f.occurrence.is_repeated() {
                w.line(&format!("for (const x of val.{prop}) {{"));
                w.indent();
                emit_ts_encode_primitive_or_named(w, &f.ty, "x", opts);
                w.dedent();
                w.line("}");
            } else {
                emit_ts_encode_value(w, &f.ty, &format!("val.{prop}"), &f.occurrence, opts);
            }
        }
        w.line("enc.endArray();");
        w.line("return enc.finish();");
    }
    w.dedent();
    w.line("}");
    w.blank();

    if opts.is_json() {
        w.line(&format!(
            "export function {dname}(data: Uint8Array): {iname} {{"
        ));
        w.indent();
        w.line("const rec: unknown = JSON.parse(new TextDecoder().decode(data));");
    } else {
        open_cbor_decoder(w, &s.name, iname);
        w.line(&format!(
            "const rec: unknown = {};",
            untag_expr(s.tagged, iname)
        ));
    }
    w.line("if (!Array.isArray(rec)) {");
    if opts.is_json() {
        w.line(&format!(
            "  throw new Error({:?});",
            format!("{iname}: expected an array")
        ));
    } else {
        w.line(&format!(
            "  throw new DecodeError(at, {}, $diag(rec));",
            lit(&format!("an array ({iname})"))
        ));
    }
    w.line("}");
    w.line("const a = rec as unknown[];");
    w.line(&format!("if (a.length < {fixed}) {{"));
    if opts.is_json() {
        w.line(&format!(
            "  throw new Error(`{iname}: expected at least {fixed} items, got ${{a.length}}`);"
        ));
    } else {
        w.line(&format!(
            "  throw new DecodeError(at, {}, $diag(rec));",
            lit(&format!("at least {fixed} items ({iname})"))
        ));
    }
    w.line("}");
    w.line(&format!("const reps = a.length - {fixed};"));
    emit_ts_repeat_check(w, iname, rf, "reps");
    for (i, f) in s.fields.iter().enumerate() {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        let ty = ts_struct_field_type(f, opts);
        let conv_of = |item: &str, at: &str| {
            if opts.is_json() {
                ts_json_decode_expr(&f.ty, item, &f.name, opts)
            } else {
                ts_convert_expr(&f.ty, item, at, opts)
            }
        };
        if f.occurrence.is_repeated() {
            let x_at = format!("at + \"[\" + ({i} + k) + \"]\"");
            w.line(&format!(
                "const {local}: {ty} = a.slice({i}, {i} + reps).map((x, k) => {});",
                conv_of("x", &x_at)
            ));
            if !f.constraints.is_empty() {
                w.line(&format!("{local}.forEach((x, k) => {{"));
                w.indent();
                let at = (!opts.is_json()).then_some(x_at.as_str());
                emit_ts_validation(w, &f.constraints, "x", &f.name, opts.is_json(), at);
                w.dedent();
                w.line("});");
            }
        } else {
            let item = if i < ri {
                format!("a[{i}]")
            } else {
                format!("a[{} + reps]", i - 1)
            };
            let item_at = at_index(&item);
            let conv = pin_bool_literal(f, conv_of(&item, &item_at));
            w.line(&format!("const {local}: {ty} = {conv};"));
            let at = (!opts.is_json()).then_some(item_at.as_str());
            emit_ts_validation(w, &f.constraints, &local, &f.name, opts.is_json(), at);
        }
    }
    w.line("return {");
    w.indent();
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        w.line(&format!("{prop}: {},", field_local(&prop)));
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
}

fn emit_struct_encode_json(
    w: &mut IndentWriter,
    s: &StructDef,
    iname: &str,
    fname: &str,
    opts: &CodegenOptions,
) {
    let fields: Vec<_> = if opts.dcbor {
        let mut fs: Vec<_> = s.fields.iter().collect();
        fs.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
        fs
    } else {
        s.fields.iter().collect()
    };

    w.line(&format!(
        "export function {fname}(val: {iname}): Uint8Array {{"
    ));
    w.indent();
    w.line("const _map: Record<string, unknown> = {};");
    for f in &fields {
        let prop = to_snake_case(&f.name);
        let key_text = cddlc_codegen::field_key_json(&f.key);
        let key = key_text.as_str();
        let expr = ts_json_encode_expr(&f.ty, &format!("val.{prop}"), opts);
        match &f.occurrence {
            Occurrence::Optional => {
                w.line(&format!(
                    "if (val.{prop} !== undefined) _map[{key:?}] = {expr};"
                ));
            }
            _ => {
                w.line(&format!("_map[{key:?}] = {expr};"));
            }
        }
    }
    // Each computed member's entries in turn (dgtlrift/cddlc#136).
    for r in s.rest.iter().chain(&s.more_rests) {
        let conv = ts_json_encode_expr(&r.val_ty, "value", opts);
        w.line(&format!(
            "for (const [key, value] of val.{}) {{",
            to_snake_case(&r.name)
        ));
        w.indent();
        w.line(&format!("if (Object.prototype.hasOwnProperty.call(_map, key)) throw new Error(`{iname}: other entry ${{key}} is a named member's key`);"));
        w.line(&format!("_map[key] = {conv};"));
        w.dedent();
        w.line("}");
    }
    w.line("return new TextEncoder().encode(JSON.stringify(_map));");
    w.dedent();
    w.line("}");
}

fn emit_struct_encode_cbor(
    w: &mut IndentWriter,
    s: &StructDef,
    iname: &str,
    fname: &str,
    opts: &CodegenOptions,
) {
    let fields: Vec<_> = if opts.dcbor {
        let mut fs: Vec<_> = s.fields.iter().collect();
        fs.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
        fs
    } else {
        s.fields.iter().collect()
    };

    w.line(&format!(
        "export function {fname}(val: {iname}): Uint8Array {{"
    ));
    w.indent();
    w.line("const enc = new CborEncoder();");

    if let Some(tag) = s.tagged {
        w.line(&format!("enc.tag({});", tag.0));
    }

    // An absent optional member is left out of the map, and the map header
    // counts only the members written, as in the other backends (dgtlrift/cddlc#64).
    let optional: Vec<String> = fields
        .iter()
        .filter(|f| matches!(f.occurrence, Occurrence::Optional))
        .map(|f| to_snake_case(&f.name))
        .collect();
    let required = fields.len() - optional.len();
    let rest_size: String = s
        .rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| format!(" + val.{}.size", to_snake_case(&r.name)))
        .collect();
    if optional.is_empty() {
        w.line(&format!("enc.startMap({required}{rest_size});"));
    } else {
        let present: Vec<String> = optional
            .iter()
            .map(|p| format!("(val.{p} !== undefined ? 1 : 0)"))
            .collect();
        w.line(&format!(
            "enc.startMap({required} + {}{rest_size});",
            present.join(" + ")
        ));
    }
    for f in &fields {
        let prop = to_snake_case(&f.name);
        let expr = format!("val.{prop}");
        if matches!(f.occurrence, Occurrence::Optional) {
            w.line(&format!("if ({expr} !== undefined) {{"));
            w.indent();
            w.line(&ts_key_write(&f.key));
            emit_ts_encode_primitive_or_named(w, &f.ty, &expr, opts);
            w.dedent();
            w.line("}");
        } else {
            w.line(&ts_key_write(&f.key));
            emit_ts_encode_value(w, &f.ty, &expr, &f.occurrence, opts);
        }
    }
    // Each computed member's entries in turn (dgtlrift/cddlc#136).
    for r in s.rest.iter().chain(&s.more_rests) {
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| format!("{:?}", cddlc_codegen::field_key_json(&f.key)))
            .collect();
        w.line(&format!(
            "for (const [key, value] of val.{}) {{",
            to_snake_case(&r.name)
        ));
        w.indent();
        if rest_text(r) {
            w.line(&format!("if ({}.includes(key)) throw new Error(`{iname}: other entry ${{key}} is a named member's key`);", key_list(&named)));
            w.line("enc.text(key);");
        } else {
            // Keys of their own type: integers, or a choice of integers and
            // text (dgtlrift/cddlc#181).
            w.line(&format!(
                "if ({}) throw new Error(`{iname}: other entry ${{String(key)}} is a named member's key`);",
                named_key_test(&s.fields, "key")
            ));
            emit_ts_encode_primitive_or_named(w, &r.key_ty, "key", opts);
        }
        emit_ts_encode_primitive_or_named(w, &r.val_ty, "value", opts);
        w.dedent();
        w.line("}");
    }
    w.line("enc.endMap();");
    w.line("return enc.finish();");
    w.dedent();
    w.line("}");
}

/// The local a decoder holds field `prop` in: prefixed, so a field can't share a name
/// with the decoder's own locals (`data`, `raw`, `m`, `map`, `decoded`), whatever the
/// schema calls it.
fn field_local(prop: &str) -> String {
    format!("f_{prop}")
}

fn emit_struct_decode_json(
    w: &mut IndentWriter,
    s: &StructDef,
    iname: &str,
    dname: &str,
    wire: Option<&WireOrderNames>,
    opts: &CodegenOptions,
) {
    w.line(&format!(
        "export function {dname}(data: Uint8Array): {iname} {{"
    ));
    w.indent();
    w.line("const raw: unknown = JSON.parse(new TextDecoder().decode(data));");
    w.line("if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {");
    w.indent();
    w.line("throw new Error('Expected JSON object');");
    w.dedent();
    w.line("}");
    w.line("const m = raw as Record<string, unknown>;");
    // A map has only the members its schema gives it (RFC 8610 §3.5;
    // dgtlrift/cddlc#102), unless it has other entries.
    if s.rest.is_none() {
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| format!("{:?}", cddlc_codegen::field_key_json(&f.key)))
            .collect();
        w.line(&format!(
            "for (const key of Object.keys(m)) if (!{}.includes(key)) throw new Error(`{iname}: unknown member ${{key}}`);",
            key_list(&named)
        ));
    }
    w.blank();

    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        let key_text = cddlc_codegen::field_key_json(&f.key);
        let key = key_text.as_str();
        let ty = ts_struct_field_type(f, opts);
        match &f.occurrence {
            Occurrence::Optional => {
                w.line(&format!(
                    "const {local}: {ty} | undefined = m[{key:?}] {}",
                    optional_present(&f.ty)
                ));
                w.indent();
                let conv = pin_bool_literal(
                    f,
                    ts_json_decode_expr(&f.ty, &format!("m[{key:?}]"), key, opts),
                );
                w.line(&format!("? {conv}"));
                w.line(": undefined;");
                w.dedent();
            }
            _ => {
                // A type-or-null member may be null (dgtlrift/cddlc#224).
                let missing = if may_hold_null(&f.ty) {
                    "=== undefined"
                } else {
                    "== null"
                };
                w.line(&format!(
                    "if (m[{key:?}] {missing}) throw new Error('Missing field {key}');"
                ));
                let conv = pin_bool_literal(
                    f,
                    ts_json_decode_expr(&f.ty, &format!("m[{key:?}]"), key, opts),
                );
                w.line(&format!("const {local}: {ty} = {conv};"));
                emit_ts_validation(w, &f.constraints, &local, key, opts.is_json(), None);
            }
        }
    }
    w.blank();

    if let Some(r) = &s.rest {
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| format!("{:?}", cddlc_codegen::field_key_json(&f.key)))
            .collect();
        if let Some(n) = wire {
            emit_routed_rests_json(w, s, iname, &named, n, opts);
        } else {
            let val = ts_json_decode_expr(&r.val_ty, "value", &format!("{iname} value"), opts);
            w.line(&format!(
                "const rest = new Map(Object.entries(m).filter(([key]) => !{}.includes(key)).map(([key, value]) => [key, {val}] as const));",
                key_list(&named)
            ));
        }
    }
    if wire.is_some() {
        w.line(&format!("const out: {iname} = {{"));
    } else {
        w.line("return {");
    }
    w.indent();
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        w.line(&format!("{prop}: {local},"));
    }
    if wire.is_some() {
        for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
            w.line(&format!("{}: {},", to_snake_case(&r.name), rest_local(i)));
        }
    } else if let Some(r) = &s.rest {
        w.line(&format!("{}: rest,", to_snake_case(&r.name)));
    }
    w.dedent();
    w.line("};");
    // Not enumerable, so comparisons leave it out (dgtlrift/cddlc#136).
    if let Some(n) = wire {
        w.line(&format!(
            "Object.defineProperty(out, {}, {{ value: order, enumerable: false }});",
            lit(&n.prop)
        ));
        w.line("return out;");
    }
    w.dedent();
    w.line("}");
}

/// JSON's [`emit_routed_rests`]: an object's keys are all text, so an entry no
/// named member takes goes to the first text-keyed member, in schema order,
/// whose key's `.regexp` and `.size` it meets and that has room for it
/// (dgtlrift/cddlc#136).
fn emit_routed_rests_json(
    w: &mut IndentWriter,
    s: &StructDef,
    iname: &str,
    named: &[String],
    wire: &WireOrderNames,
    opts: &CodegenOptions,
) {
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    for (i, r) in rests.iter().enumerate() {
        w.line(&format!(
            "const {} = new Map<string, {}>();",
            rest_local(i),
            ts_typeref(&r.val_ty, opts)
        ));
    }
    w.line(&format!("const order: {}[] = [];", wire.key));
    w.line("for (const [key, value] of Object.entries(m)) {");
    w.indent();
    w.line(&format!("if ({}.includes(key)) continue;", key_list(named)));
    let mut taken_all = false;
    for (i, r) in rests.iter().enumerate() {
        let l = rest_local(i);
        let mut conds: Vec<String> = Vec::new();
        if let Some(max) = cddlc_ir::member_bounds(&r.occurrence).1 {
            conds.push(format!("{l}.size < {max}"));
        }
        conds.extend(
            r.key_constraints
                .iter()
                .filter_map(|c| ts_constraint_check(c, "key", true)),
        );
        let read = format!(
            "{l}.set(key, {});",
            ts_json_decode_expr(&r.val_ty, "value", &format!("{iname} value"), opts)
        );
        let add = format!(
            "order.push({{ member: {}, key }});",
            lit(&to_snake_case(&r.name))
        );
        // A member that takes any key takes the rest.
        if conds.is_empty() {
            w.line(&read);
            w.line(&add);
            taken_all = true;
            break;
        }
        w.line(&format!("if ({}) {{", conds.join(" && ")));
        w.indent();
        w.line(&read);
        w.line(&add);
        w.line("continue;");
        w.dedent();
        w.line("}");
    }
    if !taken_all {
        w.line(&format!(
            "throw new Error(`{iname}: no other members take ${{key}}`);"
        ));
    }
    w.dedent();
    w.line("}");
    for (i, r) in rests.iter().enumerate() {
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if min > 0 {
            w.line(&format!(
                "if ({}.size < {min}) throw new Error({});",
                rest_local(i),
                lit(&format!("{iname}: at least {min} entries for '{}'", r.name))
            ));
        }
    }
}

fn emit_struct_decode_cbor(
    w: &mut IndentWriter,
    s: &StructDef,
    iname: &str,
    wire: Option<&WireOrderNames>,
    opts: &CodegenOptions,
) {
    open_cbor_decoder(w, &s.name, iname);
    w.line(&format!(
        "const map: unknown = {};",
        untag_expr(s.tagged, iname)
    ));

    w.line(&format!("const m = $map(map, at, {});", lit(iname)));
    // A map has only the members its schema gives it (RFC 8610 §3.5;
    // dgtlrift/cddlc#102), unless it has other entries.
    if s.rest.is_none() {
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| format!("{:?}", cddlc_codegen::field_key_json(&f.key)))
            .collect();
        w.line(&format!(
            "for (const key of Object.keys(m)) if (!{}.includes(key)) throw new DecodeError(at + $seg(key), {}, $diag(m[key]));",
            key_list(&named),
            lit(&format!("no other members ({iname})"))
        ));
    }
    w.blank();

    // With other entries keyed by integers, `1` and `"1"` may both be keys: a
    // named member is read by its key's type (dgtlrift/cddlc#181).
    let several = !s.more_rests.is_empty();
    let typed = several || s.rest.as_ref().is_some_and(|r| !rest_text(r));
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        let key_text = cddlc_codegen::field_key_json(&f.key);
        let key = key_text.as_str();
        let ty = ts_struct_field_type(f, opts);
        let get = if typed {
            match &f.key {
                FieldKey::Text(t) => format!("$member(m, {})", lit(t)),
                FieldKey::Int(n) => format!("$member(m, {n}n)"),
                FieldKey::Uint(n) => format!("$member(m, {n}n)"),
            }
        } else {
            format!("m[{key:?}]")
        };
        match &f.occurrence {
            Occurrence::Optional => {
                w.line(&format!(
                    "const {local}: {ty} | undefined = {get} {}",
                    optional_present(&f.ty)
                ));
                w.indent();
                let f_at = at_key("at", &f.key);
                let conv = pin_bool_literal(f, ts_convert_expr(&f.ty, &get, &f_at, opts));
                w.line(&format!("? {conv}"));
                w.line(": undefined;");
                w.dedent();
                if !f.constraints.is_empty() {
                    w.line(&format!("if ({local} !== undefined) {{"));
                    w.indent();
                    emit_ts_validation(w, &f.constraints, &local, key, false, Some(&f_at));
                    w.dedent();
                    w.line("}");
                }
            }
            _ => {
                let missing = if may_hold_null(&f.ty) {
                    "=== undefined"
                } else {
                    "== null"
                };
                w.line(&format!(
                    "if ({get} {missing}) throw new DecodeError(at, {}, $diag(m));",
                    lit(&format!("member '{key}' ({iname})"))
                ));
                let f_at = at_key("at", &f.key);
                let conv = pin_bool_literal(f, ts_convert_expr(&f.ty, &get, &f_at, opts));
                w.line(&format!("const {local}: {ty} = {conv};"));
                emit_ts_validation(w, &f.constraints, &local, key, false, Some(&f_at));
            }
        }
    }
    w.blank();

    if let Some(n) = wire {
        emit_routed_rests(w, s, iname, n, opts);
    } else if let Some(r) = &s.rest {
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| format!("{:?}", cddlc_codegen::field_key_json(&f.key)))
            .collect();
        let val = ts_convert_expr(&r.val_ty, "value", "at + $seg(key)", opts);
        if rest_text(r) {
            w.line(&format!(
                "const rest = new Map(Object.entries(m).filter(([key]) => !{}.includes(key)).map(([key, value]) => [key, {val}] as const));",
                key_list(&named)
            ));
        } else {
            // The keys as decoded, each read as its type; one of another type
            // is a member the type doesn't have, as in a struct
            // (dgtlrift/cddlc#181, #318).
            let key = ts_convert_expr(&r.key_ty, "key", "at + $seg(key)", opts);
            w.line(&format!(
                "const rest = new Map($entries(m).filter(([key]) => !({})).map(([key, value]) => [$otherKey(() => {key}, value, at + $seg(key), {}), {val}] as const));",
                named_key_test(&s.fields, "key"),
                lit(&format!("no other members ({iname})"))
            ));
        }
    }
    if wire.is_some() {
        w.line(&format!("const out: {iname} = {{"));
    } else {
        w.line("return {");
    }
    w.indent();
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        let local = field_local(&prop);
        w.line(&format!("{prop}: {local},"));
    }
    if several {
        for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
            w.line(&format!("{}: {},", to_snake_case(&r.name), rest_local(i)));
        }
    } else if let Some(r) = &s.rest {
        w.line(&format!("{}: rest,", to_snake_case(&r.name)));
    }
    w.dedent();
    w.line("};");
    // Not enumerable, so comparisons leave it out (dgtlrift/cddlc#136).
    if let Some(n) = wire {
        w.line(&format!(
            "Object.defineProperty(out, {}, {{ value: order, enumerable: false }});",
            lit(&n.prop)
        ));
        w.line("return out;");
    }
    w.dedent();
    w.line("}");
}

/// The local a decoder holds a map's `i`th computed member's entries in.
fn rest_local(i: usize) -> String {
    if i == 0 {
        "rest".to_owned()
    } else {
        format!("rest_{}", i + 1)
    }
}

/// Reads the other entries of a map with several members with computed keys
/// (dgtlrift/cddlc#136). In wire order, an entry no named member takes goes to
/// the first of them, in schema order, whose key type it matches and that has
/// room for it; then each must have its fewest entries.
fn emit_routed_rests(
    w: &mut IndentWriter,
    s: &StructDef,
    iname: &str,
    wire: &WireOrderNames,
    opts: &CodegenOptions,
) {
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    for (i, r) in rests.iter().enumerate() {
        let key = if rest_text(r) {
            "string".to_owned()
        } else {
            ts_typeref(&r.key_ty, opts)
        };
        w.line(&format!(
            "const {} = new Map<{key}, {}>();",
            rest_local(i),
            ts_typeref(&r.val_ty, opts)
        ));
    }
    w.line(&format!("const order: {}[] = [];", wire.key));
    // The decoded map keeps its entries in wire order.
    w.line("for (const [key, value] of $entries(m)) {");
    w.indent();
    w.line(&format!(
        "if ({}) continue;",
        named_key_test(&s.fields, "key")
    ));
    for (i, r) in rests.iter().enumerate() {
        let l = rest_local(i);
        // A member with a most entries takes one only while it has room.
        match cddlc_ir::member_bounds(&r.occurrence).1 {
            Some(max) => w.line(&format!("if ({l}.size < {max}) {{")),
            None => w.line("{"),
        }
        w.indent();
        let read = if rest_text(r) {
            "$text(key, at + $seg(key))".to_owned()
        } else {
            ts_convert_expr(&r.key_ty, "key", "at + $seg(key)", opts)
        };
        w.line(&format!("const k = $tryKey(() => {read});"));
        // A key that breaks the key's `.regexp` or `.size` goes on to the next
        // member (dgtlrift/cddlc#136).
        let key_ok: String = r
            .key_constraints
            .iter()
            .filter_map(|c| ts_constraint_check(c, "k", opts.is_json()))
            .map(|c| format!(" && {c}"))
            .collect();
        if key_ok.is_empty() {
            w.line("if (k !== $NO_KEY) {");
        } else {
            w.line(&format!(
                "if (k !== $NO_KEY && typeof k === \"string\"{key_ok}) {{"
            ));
        }
        w.indent();
        w.line(&format!(
            "{l}.set(k, {});",
            ts_convert_expr(&r.val_ty, "value", "at + $seg(key)", opts)
        ));
        w.line(&format!(
            "order.push({{ member: {}, key: k }});",
            lit(&to_snake_case(&r.name))
        ));
        w.line("continue;");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    }
    w.line(&format!(
        "throw new DecodeError(at + $seg(key), {}, $diag(value));",
        lit(&format!("no other members ({iname})"))
    ));
    w.dedent();
    w.line("}");
    for (i, r) in rests.iter().enumerate() {
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if min > 0 {
            w.line(&format!(
                "if ({}.size < {min}) throw new DecodeError(at, {}, $diag(m));",
                rest_local(i),
                lit(&format!(
                    "at least {min} entries for '{}' ({iname})",
                    r.name
                ))
            ));
        }
    }
}

/// CBOR decoders' type checks (dgtlrift/cddlc#164): each returns the value
/// with its type, or throws a `DecodeError` saying where (`at`, a path from
/// the root), what was expected and what was found; `decodeX` adds the byte
/// offset, found by walking the input along the path, as Python's does.
const CBOR_DECODE_HELPERS: &str = r#"/**
 * Why a value didn't decode: where (`path` from the root, `$.steps[1].ok`;
 * `offset`, the item's byte offset), the item `found` there (diagnostic
 * notation) and what was `expected`. `constraint`: the item was the right
 * type but broke a control (`.le`, `.size`, ...). `attempts`: for a choice,
 * why each alternative didn't decode.
 */
export class DecodeError extends Error {
  offset: number | undefined = undefined;
  constructor(
    readonly path: string,
    readonly expected: string,
    readonly found?: string,
    readonly constraint: boolean = false,
    readonly attempts: string[] = [],
  ) {
    super(`${path}: ${constraint ? expected : "expected " + expected}${found !== undefined ? ", found " + found : ""}`);
    this.name = "DecodeError";
  }
}

/** A short diagnostic notation (RFC 8949 section 8) of a decoded item. */
function $diag(v: unknown): string {
  if (v === null || v === undefined) return "null";
  if (typeof v === "boolean") return v ? "true" : "false";
  if (typeof v === "bigint") return v.toString();
  if (typeof v === "number") {
    if (Number.isNaN(v)) return "nan";
    if (!Number.isFinite(v)) return v > 0 ? "inf" : "-inf";
    return String(v);
  }
  if (typeof v === "string") {
    const q = [...v].slice(0, 32).join("").replace(/\\/g, "\\\\").replace(/"/g, '\\"');
    return [...v].length > 32 ? `"${q}..."` : `"${q}"`;
  }
  if (v instanceof Uint8Array) {
    const hex = Array.from(v.subarray(0, 16), (b) => b.toString(16).padStart(2, "0")).join("");
    return v.length > 16 ? `h'${hex}...'` : `h'${hex}'`;
  }
  if (v instanceof CborTagged) return `${v.tag}(${$diag(v.value)})`;
  if (Array.isArray(v)) return `array(${v.length})`;
  if (v instanceof Map) return `map(${v.size})`;
  if (typeof v === "object") return `map(${Object.keys(v as object).length})`;
  return typeof v;
}

/** A map key as a step of a path: `.name`, `[1]` or `["a b"]`. */
function $seg(k: unknown): string {
  if (typeof k === "string") return /^[A-Za-z_][A-Za-z0-9_-]*$/.test(k) ? "." + k : "[" + JSON.stringify(k) + "]";
  if (typeof k === "number" || typeof k === "bigint") return `[${k}]`;
  return "[" + $diag(k) + "]";
}

// cborg reads an integer that fits as a number, as it reads a float: a float
// too large to be exact (1e300) or -0 is no integer.
function $uint(v: unknown, at: string): bigint {
  if (typeof v === "bigint" && v >= 0n) return v;
  if (typeof v === "number" && Number.isSafeInteger(v) && v >= 0 && !Object.is(v, -0)) return BigInt(v);
  throw new DecodeError(at, "an unsigned integer", $diag(v));
}

function $int(v: unknown, at: string): bigint {
  if (typeof v === "bigint") return v;
  if (typeof v === "number" && Number.isSafeInteger(v) && !Object.is(v, -0)) return BigInt(v);
  throw new DecodeError(at, "an integer", $diag(v));
}

function $float(v: unknown, at: string): number {
  if (v instanceof CborFloat) return v.value;
  if (typeof v === "number") return v;
  if (typeof v === "bigint") return Number(v);
  throw new DecodeError(at, "a number", $diag(v));
}

function $text(v: unknown, at: string): string {
  if (typeof v === "string") return v;
  throw new DecodeError(at, "text", $diag(v));
}

function $bytes(v: unknown, at: string): Uint8Array {
  if (v instanceof Uint8Array) return v;
  throw new DecodeError(at, "a byte string", $diag(v));
}

function $bool(v: unknown, at: string): boolean {
  if (typeof v === "boolean") return v;
  throw new DecodeError(at, "a bool", $diag(v));
}

function $null(v: unknown, at: string): null {
  if (v === null || v === undefined) return null;
  throw new DecodeError(at, "null", $diag(v));
}

function $tag(v: unknown, tag: number, at: string): unknown {
  if (v instanceof CborTagged && v.tag === tag) return v.value;
  throw new DecodeError(at, `CBOR tag ${tag}`, $diag(v));
}

function $map(v: unknown, at: string, what: string): Record<string, unknown> {
  if (typeof v === "object" && v !== null && !Array.isArray(v) && !(v instanceof Uint8Array) && !(v instanceof CborTagged)) {
    return v as Record<string, unknown>;
  }
  throw new DecodeError(at, `a map (${what})`, $diag(v));
}

function $array(v: unknown, at: string, what: string): unknown[] {
  if (Array.isArray(v)) return v;
  throw new DecodeError(at, `an array (${what})`, $diag(v));
}

/** A choice: the first alternative `v` decodes as, in order; why each didn't, otherwise. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
function $choice(v: unknown, at: string, choice: string, alts: [string, () => unknown][]): any {
  const attempts: string[] = [];
  for (const [name, decode] of alts) {
    try {
      return decode();
    } catch (e) {
      attempts.push(`${name}: ${e instanceof Error ? e.message : String(e)}`);
    }
  }
  throw new DecodeError(at, `one of ${choice}`, $diag(v), false, attempts);
}

/** Whether `key` is one of a map's named members' keys: text, or an integer
 *  (a number or bigint), or an enum value (`{ kind, value }`) holding one. */
function $isKey(key: unknown, texts: string[], ints: bigint[]): boolean {
  const k = typeof key === "object" && key !== null && "value" in key ? (key as { value: unknown }).value : key;
  if (typeof k === "string") return texts.includes(k);
  if (typeof k === "number" || typeof k === "bigint") return Number.isInteger(Number(k)) && ints.includes(BigInt(k));
  return false;
}

/** A named member's value, found by its key's type: text, or an integer. */
function $member(m: Record<string, unknown>, key: string | bigint): unknown {
  for (const [k, v] of $entries(m)) {
    if (typeof key === "string" ? k === key : (typeof k === "bigint" || (typeof k === "number" && Number.isInteger(k))) && BigInt(k) === key) return v;
  }
  return undefined;
}

/** A decoded map's entries with their keys as decoded (cddlcObjects keeps them). */
function $entries(m: Record<string, unknown>): [unknown, unknown][] {
  const kept = (m as { [k: symbol]: unknown })[CDDLC_ENTRIES];
  return Array.isArray(kept) ? (kept as [unknown, unknown][]) : Object.entries(m);
}

/** An other entry's key: one of another type is a member the type doesn't
 *  have, reported as a struct's unknown member is (dgtlrift/cddlc#318). */
function $otherKey<T>(read: () => T, value: unknown, at: string, expected: string): T {
  try {
    return read();
  } catch (e) {
    if (e instanceof DecodeError) throw new DecodeError(at, expected, $diag(value));
    throw e;
  }
}

/** An other entry's key read by `read`, or `$NO_KEY` when it isn't of that
 *  type: the entry goes to another member (dgtlrift/cddlc#136). */
const $NO_KEY: unique symbol = Symbol("no key");
function $tryKey<T>(read: () => T): T | typeof $NO_KEY {
  try {
    return read();
  } catch (e) {
    if (e instanceof DecodeError) return $NO_KEY;
    throw e;
  }
}

/** A repeated group's members, read as one record: an error at `at[base][m]`
 *  is at `at[base + m]`, the member's index in the array. */
function $inGroup<T>(decode: () => T, at: string, base: number): T {
  try {
    return decode();
  } catch (e) {
    const prefix = `${at}[${base}]`;
    const m = e instanceof DecodeError && e.path.startsWith(prefix) ? /^\[([0-9]+)\]/.exec(e.path.slice(prefix.length)) : null;
    if (!m || !(e instanceof DecodeError)) throw e;
    const path = `${at}[${base + Number(m[1])}]` + e.path.slice(prefix.length + m[0].length);
    throw new DecodeError(path, e.expected, e.found, e.constraint, e.attempts);
  }
}

/** A control broken: the value was the right type, but not one the schema allows. */
function $constraint(at: string, msg: string, v: unknown): DecodeError {
  return new DecodeError(at, msg, $diag(v), true);
}

/** A CBOR item's major type, argument (-1: indefinite length) and the offset after its head. */
function $head(d: Uint8Array, pos: number): [number, number, number] {
  const ib = d[pos];
  if (ib === undefined) throw new Error("truncated");
  const info = ib & 31;
  if (info < 24) return [ib >> 5, info, pos + 1];
  if (info === 31) return [ib >> 5, -1, pos + 1];
  const n = 1 << (info - 24);
  let arg = 0;
  for (let i = 1; i <= n; i++) arg = arg * 256 + (d[pos + i] ?? 0);
  return [ib >> 5, arg, pos + 1 + n];
}

/** The offset after the CBOR item at `pos`. */
function $skip(d: Uint8Array, pos: number): number {
  const [major, arg, p0] = $head(d, pos);
  let p = p0;
  if (major === 6) return $skip(d, p);
  if (arg < 0 && major >= 2 && major <= 5) {
    while (d[p] !== 0xff) p = $skip(d, p);
    return p + 1;
  }
  if (major === 2 || major === 3) return p + arg;
  const n = major === 4 ? arg : major === 5 ? arg * 2 : 0;
  for (let i = 0; i < n; i++) p = $skip(d, p);
  return p;
}

/** The byte offset of the item at `path` (`$.steps[1].ok`) in `data`: in a map,
 *  `.name` and `[1]` are keys; in an array, `[1]` is an index. */
function $offset(data: Uint8Array, path: string): number | undefined {
  try {
    let pos = 0;
    const re = /\.([A-Za-z_][A-Za-z0-9_-]*)|\[(-?[0-9]+)\]|\[("(?:[^"\\]|\\.)*")\]/g;
    re.lastIndex = 1;
    for (let m = re.exec(path); m !== null; m = re.exec(path)) {
      let [major, arg, inner] = $head(data, pos);
      while (major === 6) [major, arg, inner] = $head(data, inner);
      const want: unknown = m[1] ?? (m[2] !== undefined ? BigInt(m[2]) : JSON.parse(m[3]!));
      if (major === 4 && m[2] !== undefined) {
        for (let i = 0; i < Number(m[2]); i++) inner = $skip(data, inner);
        pos = inner;
      } else if (major === 5) {
        let found = false;
        for (let n = 0; arg < 0 ? data[inner] !== 0xff : n < arg; n++) {
          const end = $skip(data, inner);
          const key = cborgDecode(data.subarray(inner, end));
          const same = typeof want === "bigint" ? (typeof key === "number" || typeof key === "bigint") && BigInt(key) === want : key === want;
          if (same) {
            pos = end;
            found = true;
            break;
          }
          inner = $skip(data, end);
        }
        if (!found) return undefined;
      } else {
        return undefined;
      }
    }
    return pos;
  } catch {
    return undefined;
  }
}

/** Decodes `data` with `from`, the error (if any) given its byte offset. */
function $decode<T>(data: Uint8Array, from: (raw: unknown, at: string) => T): T {
  let raw: unknown;
  try {
    raw = decodeCbor(data);
  } catch (e) {
    throw new DecodeError("$", "well-formed CBOR", e instanceof Error ? e.message : String(e));
  }
  try {
    return from(raw, "$");
  } catch (e) {
    if (e instanceof DecodeError) {
      e.offset = $offset(data, e.path);
      throw e;
    }
    if (e instanceof ValidationError) {
      const d = new DecodeError("$", e.message, undefined, true);
      d.offset = 0;
      throw d;
    }
    throw e;
  }
}"#;

/// base64url encode and decode, without padding, in plain TypeScript.
const BASE64URL_HELPERS: &str = r#"const B64URL = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';

function toBase64Url(bytes: Uint8Array): string {
  let out = '';
  for (let i = 0; i < bytes.length; i += 3) {
    const b0 = bytes[i] ?? 0;
    const b1 = bytes[i + 1] ?? 0;
    const b2 = bytes[i + 2] ?? 0;
    const n = (b0 << 16) | (b1 << 8) | b2;
    const chars = Math.min(4, Math.ceil(((bytes.length - i) * 8) / 6));
    for (let j = 0; j < chars; j++) {
      out += B64URL.charAt((n >> (18 - 6 * j)) & 63);
    }
  }
  return out;
}

function fromBase64Url(s: string): Uint8Array {
  const clean = s.replace(/=+$/, '');
  const out = new Uint8Array(Math.floor((clean.length * 6) / 8));
  let bits = 0;
  let acc = 0;
  let k = 0;
  for (const ch of clean) {
    const v = B64URL.indexOf(ch);
    if (v < 0) throw new Error(`Invalid base64url character: ${ch}`);
    acc = (acc << 6) | v;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out[k++] = (acc >> bits) & 0xff;
    }
  }
  return out;
}"#;

/// Type checks for JSON decoders: each returns the value with its type, or throws an
/// error naming where it was (`at`). JSON has no NaN or infinity, so any number is a valid
/// float; `int` and `uint` must also be integers, `uint` at least 0.
const JSON_CHECK_HELPERS: &str = r#"function jsonKind(v: unknown): string {
  return v === null ? 'null' : Array.isArray(v) ? 'array' : typeof v;
}

function expectString(v: unknown, at: string): string {
  if (typeof v !== 'string') throw new Error(`${at}: expected a string, got ${jsonKind(v)}`);
  return v;
}

function expectNumber(v: unknown, at: string): number {
  if (typeof v !== 'number' || !Number.isFinite(v)) throw new Error(`${at}: expected a number, got ${jsonKind(v)}`);
  return v;
}

function expectInt(v: unknown, at: string): number {
  const n = expectNumber(v, at);
  if (!Number.isInteger(n)) throw new Error(`${at}: expected an integer, got ${n}`);
  return n;
}

function expectUint(v: unknown, at: string): number {
  const n = expectInt(v, at);
  if (n < 0) throw new Error(`${at}: expected an unsigned integer, got ${n}`);
  return n;
}

function expectBool(v: unknown, at: string): boolean {
  if (typeof v !== 'boolean') throw new Error(`${at}: expected a boolean, got ${jsonKind(v)}`);
  return v;
}

function expectNull(v: unknown, at: string): null {
  if (v !== null) throw new Error(`${at}: expected null, got ${jsonKind(v)}`);
  return null;
}"#;

/// The CDDL string of a `tstr` or `null` enum variant: its literal, or (for variants
/// without one) the historical lowercased-name fallback.
fn variant_str(v: &EnumVariant) -> String {
    cddlc_codegen::enum_variant_text(v)
}

/// The integer of an int-literal enum variant (the `2` in `priority = 1 / 2 / 3`),
/// as TypeScript source digits.
fn int_literal(v: &EnumVariant) -> Option<String> {
    let lit = v.constraints.iter().find_map(|c| match c {
        Constraint::Eq(LiteralValue::Uint(n)) => Some(n.to_string()),
        Constraint::Eq(LiteralValue::Int(n)) => Some(n.to_string()),
        _ => None,
    });
    match &v.ty {
        TypeRef::Primitive(Primitive::Uint | Primitive::Int) => lit,
        _ => None,
    }
}

/// Whether a `tstr` variant is a text literal (`"ok"`), not any text.
fn is_text_literal(v: &EnumVariant) -> bool {
    v.constraints
        .iter()
        .any(|c| matches!(c, Constraint::Eq(LiteralValue::Text(_))))
}

/// A variant that carries no value: a string or null literal, or an integer
/// literal. A `tstr` variant that isn't a literal holds its text
/// (dgtlrift/cddlc#234).
fn is_unit_variant(v: &EnumVariant) -> bool {
    matches!(&v.ty, TypeRef::Primitive(Primitive::Null))
        || (matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr)) && is_text_literal(v))
        || int_literal(v).is_some()
}

// ── Enum (discriminated union) ────────────────────────────────────────────────

fn emit_enum(w: &mut IndentWriter, e: &EnumDef, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&e.name);
    let fname = encode_fn_name(&e.name);
    let dname = decode_fn_name(&e.name);

    cddlc_codegen::emit_doc_lines(
        w,
        e.doc.as_deref(),
        cddlc_codegen::DocStyle::Block { open: "/**" },
    );
    if e.deprecated {
        w.line("/** @deprecated */");
    }

    // Discriminated union type
    w.line(&format!("export type {type_name} ="));
    w.indent();
    for (i, v) in e.variants.iter().enumerate() {
        let vname = to_pascal_case(&v.name);
        let sep = if i < e.variants.len() - 1 { " |" } else { ";" };
        match &v.ty {
            _ if is_unit_variant(v) => {
                w.line(&format!("{{ readonly kind: {:?} }}{sep}", vname));
            }
            TypeRef::Primitive(p) => {
                let ts = ts_primitive(p, opts);
                w.line(&format!(
                    "{{ readonly kind: {:?}; readonly value: {ts} }}{sep}",
                    vname
                ));
            }
            TypeRef::Named(n) => {
                let ct = to_pascal_case(n);
                w.line(&format!(
                    "{{ readonly kind: {:?}; readonly value: {ct} }}{sep}",
                    vname
                ));
            }
            _ => {
                w.line(&format!("{{ readonly kind: {:?} }}{sep}", vname));
            }
        }
    }
    w.dedent();
    w.blank();

    // Encode function
    w.line(&format!(
        "export function {fname}(val: {type_name}): Uint8Array {{"
    ));
    w.indent();
    if opts.is_json() {
        w.line("switch (val.kind) {");
        w.indent();
        for v in &e.variants {
            let vname = to_pascal_case(&v.name);
            let cddl_str = variant_str(v);
            w.line(&format!("case {:?}:", vname));
            w.indent();
            match &v.ty {
                _ if int_literal(v).is_some() => {
                    let n = int_literal(v).unwrap_or_default();
                    w.line(&format!("return new TextEncoder().encode({n:?});"));
                }
                // `null` is JSON null, not text (dgtlrift/cddlc#147).
                TypeRef::Primitive(Primitive::Null) => {
                    w.line("return new TextEncoder().encode('null');");
                }
                TypeRef::Primitive(Primitive::Tstr) if is_text_literal(v) => {
                    w.line(&format!(
                        "return new TextEncoder().encode(JSON.stringify({cddl_str:?}));"
                    ));
                }
                TypeRef::Named(n) => {
                    w.line("if (!('value' in val)) throw new Error('Missing value');");
                    let ef = encode_fn_name(n);
                    w.line(&format!("return {ef}((val as any).value);"));
                }
                // Bytes are base64url text in JSON.
                TypeRef::Primitive(Primitive::Bstr) => {
                    w.line("if (!('value' in val)) throw new Error('Missing value');");
                    w.line("return new TextEncoder().encode(JSON.stringify(toBase64Url((val as any).value)));");
                }
                _ => {
                    w.line("if (!('value' in val)) throw new Error('Missing value');");
                    w.line("return new TextEncoder().encode(JSON.stringify((val as any).value));");
                }
            }
            w.dedent();
        }
        w.dedent();
        w.line("}");
        w.line("throw new Error(`Unknown kind: ${(val as any).kind}`);");
    } else {
        w.line("const enc = new CborEncoder();");
        if let Some(tag) = e.tagged {
            w.line(&format!("enc.tag({});", tag.0));
        }
        w.line("switch (val.kind) {");
        w.indent();
        for v in &e.variants {
            let vname = to_pascal_case(&v.name);
            w.line(&format!("case {:?}:", vname));
            w.indent();
            match &v.ty {
                _ if int_literal(v).is_some() => {
                    let n = int_literal(v).unwrap_or_default();
                    w.line(&format!("enc.int({n}n); break;"));
                }
                TypeRef::Primitive(Primitive::Null) => w.line("enc.null(); break;"),
                TypeRef::Primitive(Primitive::Tstr) if is_text_literal(v) => {
                    let s = variant_str(v);
                    w.line(&format!("enc.text({s:?}); break;"));
                }
                // A `tstr` variant writes its text (dgtlrift/cddlc#234).
                TypeRef::Primitive(Primitive::Tstr) => {
                    w.line("enc.text((val as any).value); break;")
                }
                TypeRef::Primitive(Primitive::Uint) => {
                    w.line("enc.uint((val as any).value); break;")
                }
                TypeRef::Primitive(Primitive::Int) => w.line("enc.int((val as any).value); break;"),
                TypeRef::Primitive(Primitive::Bool) => {
                    w.line("enc.bool((val as any).value); break;")
                }
                // A `bstr` variant writes its bytes (RFC 9360's `COSE_X509`).
                TypeRef::Primitive(Primitive::Bstr) => {
                    w.line("enc.bytes((val as any).value); break;")
                }
                TypeRef::Primitive(Primitive::Float16) => {
                    w.line("enc.float16((val as any).value); break;")
                }
                TypeRef::Primitive(Primitive::Float32) => {
                    w.line("enc.float32((val as any).value); break;")
                }
                TypeRef::Primitive(Primitive::Float64 | Primitive::Float) => {
                    w.line("enc.float64((val as any).value); break;")
                }
                TypeRef::Named(n) => {
                    let ef = encode_fn_name(n);
                    w.line(&format!("enc.writeBytes({ef}((val as any).value)); break;"));
                }
                // The value cborg decoded, written back (dgtlrift/cddlc#178).
                TypeRef::Primitive(Primitive::Any) => {
                    w.line("enc.writeBytes($encodeItem((val as any).value)); break;")
                }
                _ => w.line("enc.null(); break;"),
            }
            w.dedent();
        }
        w.dedent();
        w.line("}");
        w.line("return enc.finish();");
    }
    w.dedent();
    w.line("}");
    w.blank();

    // Decode function
    if opts.is_json() {
        w.line(&format!(
            "export function {dname}(data: Uint8Array): {type_name} {{"
        ));
        w.indent();
        w.line("const inner: unknown = JSON.parse(new TextDecoder().decode(data));");
    } else {
        open_cbor_decoder(w, &e.name, &type_name);
        w.line(&format!(
            "const inner: unknown = {};",
            untag_expr(e.tagged, &type_name)
        ));
    }

    if let Some(v) = e
        .variants
        .iter()
        .find(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Null)))
    {
        w.line(&format!(
            "if (inner === null) return {{ kind: {:?} }};",
            to_pascal_case(&v.name)
        ));
    }
    let has_str = e
        .variants
        .iter()
        .any(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr)));
    // A plain `uint` / `int` variant, which takes any integer; int-literal
    // variants are matched by value first.
    let is_int = |v: &&EnumVariant| {
        matches!(&v.ty, TypeRef::Primitive(Primitive::Uint | Primitive::Int))
            && int_literal(v).is_none()
    };
    let int_lits: Vec<(String, String)> = e
        .variants
        .iter()
        .filter_map(|v| int_literal(v).map(|n| (n, to_pascal_case(&v.name))))
        .collect();
    let is_float = |v: &&EnumVariant| {
        matches!(
            &v.ty,
            TypeRef::Primitive(
                Primitive::Float | Primitive::Float16 | Primitive::Float32 | Primitive::Float64
            )
        )
    };
    let has_int = e.variants.iter().any(|v| is_int(&v));
    // A named variant before the first one a branch takes is tried first: an
    // earlier one that takes the item is the one it decodes as (RFC 9393's
    // `$role /= tag-creator ... /= int / text`: 1 is `tag-creator`,
    // dgtlrift/cddlc#444).
    let json = opts.is_json();
    let probe_before = |w: &mut IndentWriter, takes: &dyn Fn(&EnumVariant) -> bool| {
        for v in e.variants.iter().take_while(|v| !takes(v)) {
            let TypeRef::Named(n) = &v.ty else { continue };
            let value = if json {
                format!(
                    "{}(new TextEncoder().encode(JSON.stringify(inner)))",
                    decode_fn_name(n)
                )
            } else {
                format!("{}(inner, at)", from_cbor_fn_name(n))
            };
            w.line(&format!(
                "try {{ return {{ kind: {:?}, value: {value} }}; }} catch {{ /* a later alternative */ }}",
                to_pascal_case(&v.name)
            ));
        }
    };
    let takes_text = |v: &EnumVariant| matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr));
    let takes_int = |v: &EnumVariant| int_literal(v).is_some() || is_int(&v);
    let takes_number = |v: &EnumVariant| takes_int(v) || is_float(&v);

    if has_str {
        w.line("if (typeof inner === 'string') {");
        w.indent();
        probe_before(w, &takes_text);
        w.line("switch (inner) {");
        w.indent();
        for v in &e.variants {
            if matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr)) && is_text_literal(v) {
                let vname = to_pascal_case(&v.name);
                let cddl_str = variant_str(v);
                w.line(&format!("case {cddl_str:?}: return {{ kind: {vname:?} }};"));
            }
        }
        // A `tstr` variant takes any other text (dgtlrift/cddlc#234); without
        // one, an `any` variant does (dgtlrift/cddlc#178), after the switch.
        let tstr = e
            .variants
            .iter()
            .find(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr)) && !is_text_literal(v));
        let any = e
            .variants
            .iter()
            .any(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Any)));
        match tstr {
            Some(v) => w.line(&format!(
                "default: return {{ kind: {:?}, value: inner }};",
                to_pascal_case(&v.name)
            )),
            None if any => {}
            // Other text may be a named alternative's (RFC 9115's `oid`, a
            // `.regexp` text): those are tried after the switch.
            None if e.variants.iter().any(|v| matches!(v.ty, TypeRef::Named(_))) => {}
            None if opts.is_json() => w.line(&format!(
                "default: throw new Error(`Unknown {type_name} variant: ${{inner}}`);"
            )),
            None => w.line(&format!(
                "default: throw new DecodeError(at, {}, $diag(inner));",
                lit(&format!("one of {type_name}'s alternatives"))
            )),
        }
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    }

    if opts.is_json() {
        // JSON has one number type: an integer goes to the integer variant if there is
        // one, any other number to the float variant.
        let int_v = e.variants.iter().find(is_int);
        let float_v = e.variants.iter().find(is_float);
        if int_v.is_some() || float_v.is_some() || !int_lits.is_empty() {
            w.line("if (typeof inner === 'number') {");
            w.indent();
            probe_before(w, &takes_number);
            if !int_lits.is_empty() {
                w.line("switch (inner) {");
                w.indent();
                for (n, vname) in &int_lits {
                    w.line(&format!("case {n}: return {{ kind: {vname:?} }};"));
                }
                w.dedent();
                w.line("}");
            }
            match (int_v, float_v) {
                (Some(i), Some(f)) => {
                    let (iname, fname_) = (to_pascal_case(&i.name), to_pascal_case(&f.name));
                    w.line(&format!(
                        "if (Number.isInteger(inner)) return {{ kind: {iname:?}, value: inner }};"
                    ));
                    w.line(&format!("return {{ kind: {fname_:?}, value: inner }};"));
                }
                (Some(v), None) | (None, Some(v)) => {
                    let vname = to_pascal_case(&v.name);
                    w.line(&format!("return {{ kind: {vname:?}, value: inner }};"));
                }
                (None, None) => {}
            }
            w.dedent();
            w.line("}");
        }
    } else if has_int || !int_lits.is_empty() {
        // cborg decodes small integers as `number` and large ones as `bigint`.
        w.line("if (typeof inner === 'bigint' || (typeof inner === 'number' && Number.isInteger(inner))) {");
        w.indent();
        probe_before(w, &takes_int);
        w.line("const n = BigInt(inner);");
        if !int_lits.is_empty() {
            w.line("switch (n) {");
            w.indent();
            for (n, vname) in &int_lits {
                w.line(&format!("case {n}n: return {{ kind: {vname:?} }};"));
            }
            w.dedent();
            w.line("}");
        }
        if let Some(v) = e.variants.iter().find(is_int) {
            let vname = to_pascal_case(&v.name);
            if matches!(&v.ty, TypeRef::Primitive(Primitive::Uint)) {
                w.line(&format!(
                    "if (n >= 0n) return {{ kind: {vname:?}, value: n }};"
                ));
            } else if negative_only(&v.constraints) {
                // A `nint` alternative takes only negative integers.
                w.line(&format!(
                    "if (n < 0n) return {{ kind: {vname:?}, value: n }};"
                ));
            } else {
                w.line(&format!("return {{ kind: {vname:?}, value: n }};"));
            }
        }
        w.dedent();
        w.line("}");
    }
    // A float variant takes a CBOR float (dgtlrift/cddlc#38). In a module with a
    // mixed integer/float enum, floats decode as `CborFloat`, so the integer
    // branch above never sees them and `1.0` stays a float (dgtlrift/cddlc#52);
    // elsewhere cborg returns floats as plain numbers.
    if !opts.is_json() {
        if let Some(v) = e.variants.iter().find(is_float) {
            let vname = to_pascal_case(&v.name);
            w.line("if (inner instanceof CborFloat || typeof inner === 'number') {");
            w.indent();
            w.line(&format!(
                "return {{ kind: {vname:?}, value: Number(inner) }};"
            ));
            w.dedent();
            w.line("}");
        }
    }
    if let Some(v) = e
        .variants
        .iter()
        .find(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Bool)))
    {
        let vname = to_pascal_case(&v.name);
        w.line("if (typeof inner === 'boolean') {");
        w.indent();
        w.line(&format!("return {{ kind: {vname:?}, value: inner }};"));
        w.dedent();
        w.line("}");
    }
    // A `bstr` variant takes a byte string: base64url text in JSON, when no
    // text variant took the text (RFC 9360's `COSE_X509 = bstr / [2*certs:
    // bstr]`).
    if let Some(v) = e
        .variants
        .iter()
        .find(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Bstr)))
    {
        let vname = to_pascal_case(&v.name);
        if !opts.is_json() {
            w.line(&format!(
                "if (inner instanceof Uint8Array) return {{ kind: {vname:?}, value: inner }};"
            ));
        } else if !e
            .variants
            .iter()
            .any(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr)) && !is_text_literal(v))
        {
            w.line(&format!(
                "if (typeof inner === 'string') return {{ kind: {vname:?}, value: fromBase64Url(inner) }};"
            ));
        }
    }
    // Variants of a named type (a map, an array, ...): the first whose decoder
    // accepts the value (dgtlrift/cddlc#102).
    let named: Vec<&EnumVariant> = e
        .variants
        .iter()
        .filter(|v| matches!(&v.ty, TypeRef::Named(_)))
        .collect();
    if !named.is_empty() && opts.is_json() {
        w.line("const bytes = new TextEncoder().encode(JSON.stringify(inner));");
    }
    if !opts.is_json() {
        // Why each alternative didn't decode, for the error (dgtlrift/cddlc#164).
        w.line("const attempts: string[] = [];");
    }
    for v in named {
        let TypeRef::Named(n) = &v.ty else {
            unreachable!()
        };
        let vname = to_pascal_case(&v.name);
        if opts.is_json() {
            let value = format!("{}(bytes)", decode_fn_name(n));
            w.line(&format!("try {{ return {{ kind: {vname:?}, value: {value} }}; }} catch {{ /* next variant */ }}"));
        } else {
            let value = format!("{}(inner, at)", from_cbor_fn_name(n));
            w.line(&format!(
                "try {{ return {{ kind: {vname:?}, value: {value} }}; }} catch (e) {{ attempts.push({} + (e instanceof Error ? e.message : String(e))); }}",
                lit(&format!("{}: ", cddlc_codegen::cddl_type_text(&v.ty)))
            ));
        }
    }

    // An `any` variant takes what the others don't (dgtlrift/cddlc#178).
    match e
        .variants
        .iter()
        .find(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Any)))
    {
        Some(v) => w.line(&format!(
            "return {{ kind: {:?}, value: inner }};",
            to_pascal_case(&v.name)
        )),
        None if opts.is_json() => w.line(&format!("throw new Error(`Cannot decode {type_name}`);")),
        None => w.line(&format!(
            "throw new DecodeError(at, {}, $diag(inner), false, attempts);",
            lit(&format!("one of {type_name}'s alternatives"))
        )),
    }
    w.dedent();
    w.line("}");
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

/// The length of the CBOR head of an array of `n` items.
fn array_head_len(n: usize) -> usize {
    match n {
        0..=23 => 1,
        24..=0xff => 2,
        0x100..=0xffff => 3,
        _ => 5,
    }
}

fn emit_array(w: &mut IndentWriter, a: &ArrayDef, flat: Option<usize>, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&a.name);
    let elem_ty = ts_typeref(&a.element, opts);
    let fname = encode_fn_name(&a.name);
    let dname = decode_fn_name(&a.name);

    cddlc_codegen::emit_doc_lines(
        w,
        a.doc.as_deref(),
        cddlc_codegen::DocStyle::Block { open: "/**" },
    );
    if a.deprecated {
        w.line("/** @deprecated */");
    }

    w.line(&format!(
        "export type {type_name} = ReadonlyArray<{elem_ty}>;"
    ));
    w.blank();

    // Encode
    w.line(&format!(
        "export function {fname}(val: {type_name}): Uint8Array {{"
    ));
    w.indent();
    if let (true, Some(_)) = (opts.is_json(), flat) {
        // A repeated group: each record's members, inline.
        let conv = ts_json_encode_expr(&a.element, "item", opts);
        w.line(&format!(
            "return new TextEncoder().encode(JSON.stringify(val.flatMap(item => {conv} as unknown[])));"
        ));
    } else if let Some(n) = flat {
        // A repeated group: each record's members, inline, without the
        // record's own array head.
        w.line("const enc = new CborEncoder();");
        if let Some(tag) = a.tagged {
            w.line(&format!("enc.tag({});", tag.0));
        }
        w.line(&format!("enc.startArray(val.length * {n});"));
        w.line("for (const item of val) {");
        w.indent();
        w.line(&format!(
            "enc.writeBytes({}(item).subarray({}));",
            encode_fn_name(&match &a.element {
                TypeRef::Named(e) => e.clone(),
                _ => a.name.clone(),
            }),
            array_head_len(n)
        ));
        w.dedent();
        w.line("}");
        w.line("enc.endArray();");
        w.line("return enc.finish();");
    } else if opts.is_json() {
        let conv = ts_json_encode_expr(&a.element, "item", opts);
        if conv == "item" {
            w.line("return new TextEncoder().encode(JSON.stringify(val));");
        } else {
            w.line(&format!(
                "return new TextEncoder().encode(JSON.stringify(val.map(item => {conv})));"
            ));
        }
    } else {
        // Element by element, so named and tagged elements go through their own
        // encoders (a plain `cborgEncode(val)` would drop their tags).
        w.line("const enc = new CborEncoder();");
        if let Some(tag) = a.tagged {
            w.line(&format!("enc.tag({});", tag.0));
        }
        w.line("enc.startArray(val.length);");
        w.line("for (const item of val) {");
        w.indent();
        emit_ts_encode_primitive_or_named(w, &a.element, "item", opts);
        w.dedent();
        w.line("}");
        w.line("enc.endArray();");
        w.line("return enc.finish();");
    }
    w.dedent();
    w.line("}");
    w.blank();

    // Decode
    if opts.is_json() {
        w.line(&format!(
            "export function {dname}(data: Uint8Array): {type_name} {{"
        ));
        w.indent();
        w.line("const arr: unknown = JSON.parse(new TextDecoder().decode(data));");
        w.line("if (!Array.isArray(arr)) throw new Error('Expected JSON array');");
        emit_flat_chunks(w, flat, &type_name);
        emit_ts_count_check(w, &a.occurrence, "items.length", &type_name, "items", None);
        let conv = ts_json_decode_expr(&a.element, "item", &format!("{type_name} item"), opts);
        w.line(&format!(
            "return (items as unknown[]).map(item => {conv}) as {type_name};"
        ));
    } else {
        open_cbor_decoder(w, &a.name, &type_name);
        w.line(&format!(
            "const arr: unknown = {};",
            untag_expr(a.tagged, &type_name)
        ));
        w.line(&format!(
            "if (!Array.isArray(arr)) throw new DecodeError(at, {}, $diag(arr));",
            lit(&format!("an array ({type_name})"))
        ));
        emit_flat_chunks(w, flat, &type_name);
        emit_ts_count_check(
            w,
            &a.occurrence,
            "items.length",
            &type_name,
            "items",
            Some("arr"),
        );
        // A repeated group's items are its members, inline: each group is at
        // its first member's index, as the other languages count.
        let index = match flat {
            Some(n) => format!("i * {n}"),
            None => "i".to_owned(),
        };
        let conv = ts_convert_expr(
            &a.element,
            "item",
            &format!("at + \"[\" + ({index}) + \"]\""),
            opts,
        );
        // An error in a repeated group's member is at its index in the array
        // (dgtlrift/cddlc#318).
        let conv = match flat {
            Some(_) => format!("$inGroup(() => {conv}, at, {index})"),
            None => conv,
        };
        w.line(&format!(
            "return (items as unknown[]).map((item, i) => {conv}) as {type_name};"
        ));
    }
    w.dedent();
    w.line("}");
}

/// `items`: the decoded `arr`'s elements; for a repeated group, its members
/// cut into one array per record (dgtlrift/cddlc#90).
fn emit_flat_chunks(w: &mut IndentWriter, flat: Option<usize>, type_name: &str) {
    match flat {
        Some(n) => {
            w.line(&format!(
                "if (arr.length % {n} !== 0) throw new Error('{type_name}: a partial group');"
            ));
            w.line("const items: unknown[] = [];");
            w.line(&format!(
                "for (let i = 0; i < arr.length; i += {n}) items.push(arr.slice(i, i + {n}));"
            ));
        }
        None => w.line("const items = arr;"),
    }
}

// ── Map ───────────────────────────────────────────────────────────────────────

/// A table (`{ * tstr => uint }`): a `ReadonlyMap` (dgtlrift/cddlc#82). Its keys
/// are text: cborg decodes a map to an object, which has text keys only.
fn emit_map(w: &mut IndentWriter, m: &MapDef, module: &IrModule, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&m.name);
    let key_ty = ts_typeref(&m.key_ty, opts);
    let val_ty = ts_typeref(&m.val_ty, opts);
    let fname = encode_fn_name(&m.name);
    let dname = decode_fn_name(&m.name);

    cddlc_codegen::emit_doc_lines(
        w,
        m.doc.as_deref(),
        cddlc_codegen::DocStyle::Block { open: "/**" },
    );
    if m.deprecated {
        w.line("/** @deprecated */");
    }
    w.line(&format!(
        "export type {type_name} = ReadonlyMap<{key_ty}, {val_ty}>;"
    ));
    w.blank();

    w.line(&format!(
        "export function {fname}(val: {type_name}): Uint8Array {{"
    ));
    w.indent();
    if opts.is_json() {
        let conv = ts_json_encode_expr(&m.val_ty, "value", opts);
        // A key is written as its JSON value, as text: a choice's `{ kind,
        // value }` as the integer or text it holds (RFC 9597's `int / text`).
        let key = match &m.key_ty {
            TypeRef::Named(_) => format!("String({})", ts_json_encode_expr(&m.key_ty, "key", opts)),
            _ => "key".to_owned(),
        };
        w.line(&format!(
            "return new TextEncoder().encode(JSON.stringify(Object.fromEntries([...val].map(([key, value]) => [{key}, {conv}]))));"
        ));
    } else {
        w.line("const enc = new CborEncoder();");
        if let Some(tag) = m.tagged {
            w.line(&format!("enc.tag({});", tag.0));
        }
        w.line("enc.startMap(val.size);");
        w.line("for (const [key, value] of val) {");
        w.indent();
        emit_ts_encode_primitive_or_named(w, &m.key_ty, "key", opts);
        emit_ts_encode_primitive_or_named(w, &m.val_ty, "value", opts);
        w.dedent();
        w.line("}");
        w.line("return enc.finish();");
    }
    w.dedent();
    w.line("}");
    w.blank();

    let is_object = "typeof obj !== 'object' || obj === null || Array.isArray(obj) || obj instanceof Uint8Array";
    if opts.is_json() {
        w.line(&format!(
            "export function {dname}(data: Uint8Array): {type_name} {{"
        ));
        w.indent();
        w.line("const obj: unknown = JSON.parse(new TextDecoder().decode(data));");
        w.line(&format!(
            "if ({is_object}) throw new Error('{type_name}: expected a JSON object');"
        ));
        emit_ts_count_check(
            w,
            &m.occurrence,
            "Object.keys(obj as object).length",
            &type_name,
            "entries",
            None,
        );
        let key = ts_json_decode_expr(&m.key_ty, "key", &format!("{type_name} key"), opts);
        let val = ts_json_decode_expr(&m.val_ty, "value", &format!("{type_name} value"), opts);
        // A JSON object's keys are text: an integer key is its digits, and
        // other text stays text (RFC 9597's `int / text`).
        let entries = if cddlc_codegen::key_may_be_integer(&m.key_ty, module) {
            "Object.entries(obj as Record<string, unknown>).map(([k, value]) => [/^-?[0-9]+$/.test(k) ? Number(k) : k, value] as [unknown, unknown])"
        } else {
            "Object.entries(obj as Record<string, unknown>)"
        };
        w.line(&format!(
            "return new Map({entries}.map(([key, value]) => [{key}, {val}]));"
        ));
    } else {
        open_cbor_decoder(w, &m.name, &type_name);
        w.line(&format!(
            "const obj: unknown = {};",
            untag_expr(m.tagged, &type_name)
        ));
        w.line(&format!(
            "if ({is_object}) throw new DecodeError(at, {}, $diag(obj));",
            lit(&format!("a map ({type_name})"))
        ));
        emit_ts_count_check(
            w,
            &m.occurrence,
            "$entries(obj as Record<string, unknown>).length",
            &type_name,
            "entries",
            Some("obj"),
        );
        let key = ts_convert_expr(&m.key_ty, "key", "at + $seg(key)", opts);
        let val = ts_convert_expr(&m.val_ty, "value", "at + $seg(key)", opts);
        // The keys as decoded: `Object.entries` makes an integer key text.
        w.line(&format!(
            "return new Map($entries(obj as Record<string, unknown>).map(([key, value]) => [{key}, {val}]));"
        ));
    }
    w.dedent();
    w.line("}");
}

// ── Alias ─────────────────────────────────────────────────────────────────────

fn emit_alias(w: &mut IndentWriter, a: &AliasDef, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&a.name);
    let fname = encode_fn_name(&a.name);
    let dname = decode_fn_name(&a.name);
    let inner_ty = ts_typeref(&a.ty, opts);

    cddlc_codegen::emit_doc_lines(
        w,
        a.doc.as_deref(),
        cddlc_codegen::DocStyle::Block { open: "/**" },
    );
    if a.deprecated {
        w.line("/** @deprecated */");
    }

    // Type alias
    if !alias_has_validator(a) {
        w.line(&format!("export type {type_name} = {inner_ty};"));
        w.blank();
        w.line(&format!(
            "export function {fname}(val: {type_name}): Uint8Array {{"
        ));
        w.indent();
        if opts.is_json() {
            let expr = ts_json_encode_expr(&a.ty, "val", opts);
            w.line(&format!(
                "return new TextEncoder().encode(JSON.stringify({expr}));"
            ));
        } else {
            w.line("const enc = new CborEncoder();");
            emit_ts_encode_value(w, &a.ty, "val", &Occurrence::Required, opts);
            w.line("return enc.finish();");
        }
        w.dedent();
        w.line("}");
        w.blank();
        if opts.is_json() {
            w.line(&format!(
                "export function {dname}(data: Uint8Array): {type_name} {{"
            ));
            w.indent();
            w.line("const raw: unknown = JSON.parse(new TextDecoder().decode(data));");
            let conv = ts_json_decode_expr(&a.ty, "raw", &type_name, opts);
            w.line(&format!("return {conv};"));
        } else {
            open_cbor_decoder(w, &a.name, &type_name);
            let conv = ts_convert_expr(&a.ty, "raw", "at", opts);
            w.line(&format!("return {conv};"));
        }
        w.dedent();
        w.line("}");
        return;
    }

    // Branded type for constrained/tagged aliases
    w.line(&format!(
        "export type {type_name} = {inner_ty} & {{ readonly __brand: '{type_name}' }};"
    ));
    w.blank();

    // Validate function
    w.line(&format!(
        "export function validate{type_name}(val: {inner_ty}): {type_name} {{"
    ));
    w.indent();
    for c in &a.constraints {
        if let Some(check) = ts_constraint_check(c, "val", opts.is_json()) {
            let msg = ts_constraint_description(c, opts.is_json());
            w.line(&format!(
                "if (!({check})) throw new ValidationError({type_name:?}, {msg:?});"
            ));
        }
    }
    w.line(&format!("return val as {type_name};"));
    w.dedent();
    w.line("}");
    w.blank();

    // Encode
    w.line(&format!(
        "export function {fname}(val: {type_name}): Uint8Array {{"
    ));
    w.indent();
    if opts.is_json() {
        let expr = ts_json_encode_expr(&a.ty, "val", opts);
        w.line(&format!(
            "return new TextEncoder().encode(JSON.stringify({expr}));"
        ));
    } else {
        w.line("const enc = new CborEncoder();");
        if let Some(tag) = a.tagged {
            w.line(&format!("enc.tag({});", tag.0));
        }
        emit_ts_encode_primitive_or_named(w, &a.ty, "val", opts);
        w.line("return enc.finish();");
    }
    w.dedent();
    w.line("}");
    w.blank();

    // Decode with validation
    if opts.is_json() {
        w.line(&format!(
            "export function {dname}(data: Uint8Array): {type_name} {{"
        ));
        w.indent();
        w.line("const raw: unknown = JSON.parse(new TextDecoder().decode(data));");
        let conv = ts_json_decode_expr(&a.ty, "raw", &type_name, opts);
        w.line(&format!("const val = {conv};"));
    } else {
        open_cbor_decoder(w, &a.name, &type_name);
        let conv = ts_convert_expr(&a.ty, &untag_expr(a.tagged, &type_name), "at", opts);
        w.line(&format!("const val = {conv};"));
        // A broken control is a DecodeError at the alias's path (dgtlrift/cddlc#164).
        w.line("try {");
        w.line(&format!("  return validate{type_name}(val);"));
        w.line("} catch (e) {");
        w.line("  if (e instanceof ValidationError) throw $constraint(at, e.message, val);");
        w.line("  throw e;");
        w.line("}");
        w.dedent();
        w.line("}");
        return;
    }
    w.line(&format!("return validate{type_name}(val);"));
    w.dedent();
    w.line("}");
}

// ── JSON encode/decode expression helpers ─────────────────────────────────────

/// Produce an expression that converts a TS value to its JSON-serializable form.
fn ts_json_encode_expr(ty: &TypeRef, expr: &str, opts: &CodegenOptions) -> String {
    match ty {
        TypeRef::Primitive(Primitive::Bstr) => format!("toBase64Url({expr})"),
        TypeRef::Named(n) => {
            let ef = encode_fn_name(n);
            // encode returns Uint8Array; convert to JSON string and parse back
            format!("JSON.parse(new TextDecoder().decode({ef}({expr})))")
        }
        TypeRef::Tagged(_, inner) => ts_json_encode_expr(inner, expr, opts),
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "({expr} === null ? null : {})",
            ts_json_encode_expr(or_null(cs).unwrap(), expr, opts)
        ),
        // A choice with named types: the first alternative whose encoder
        // takes the value and whose decoder takes what it wrote (RFC 8990's
        // `locator-option / []`, dgtlrift/cddlc#438), else as it is, a
        // primitive other than bytes (webdriver-bidi's `script.LocalValue /
        // text`, dgtlrift/cddlc#443).
        TypeRef::Choice(cs)
            if cs.iter().any(|c| matches!(c, TypeRef::Named(_)))
                && !cs
                    .iter()
                    .any(|c| matches!(c, TypeRef::Primitive(Primitive::Bstr))) =>
        {
            let tries: String = cs
                .iter()
                .filter_map(|c| match c {
                    TypeRef::Named(n) => Some(format!(
                        "try {{ const b = {}(v); {}(b); return JSON.parse(new TextDecoder().decode(b)); }} catch {{ /* next alternative */ }} ",
                        encode_fn_name(n),
                        decode_fn_name(n)
                    )),
                    _ => None,
                })
                .collect();
            format!("((v: any) => {{ {tries}return v; }})({expr})")
        }
        _ => expr.to_owned(),
    }
}

/// Produce an expression that converts a JSON-decoded `unknown` value to the correct TS type.
/// The decoding of a JSON value `raw_expr` of type `ty`. `at` names where the value is (a
/// field, an array's items, a type) for type errors.
fn ts_json_decode_expr(ty: &TypeRef, raw_expr: &str, at: &str, opts: &CodegenOptions) -> String {
    match ty {
        TypeRef::Primitive(p) => ts_json_convert_primitive(p, raw_expr, at),
        TypeRef::Named(n) => {
            let df = decode_fn_name(n);
            format!("{df}(new TextEncoder().encode(JSON.stringify({raw_expr})))")
        }
        TypeRef::Tagged(_, inner) => ts_json_decode_expr(inner, raw_expr, at, opts),
        TypeRef::Choice(cs) if cs.iter().all(|c| matches!(c, TypeRef::Primitive(_))) => {
            let alts: Vec<String> = cs
                .iter()
                .map(|c| ts_json_decode_expr(c, "_c", at, opts))
                .collect();
            choice_expr(raw_expr, &alts, at)
        }
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "({raw_expr} === null ? null : {})",
            ts_json_decode_expr(or_null(cs).unwrap(), raw_expr, at, opts)
        ),
        // Any other choice: the first alternative it decodes as.
        TypeRef::Choice(cs) if !cs.is_empty() => {
            let alts: Vec<String> = cs
                .iter()
                .map(|c| ts_json_decode_expr(c, "_c", at, opts))
                .collect();
            choice_expr(raw_expr, &alts, at)
        }
        TypeRef::Choice(_) => format!("{raw_expr} as unknown"),
    }
}

/// A checked JSON primitive (issue #2): the value with its type, or an error naming `at`.
fn ts_json_convert_primitive(p: &Primitive, expr: &str, at: &str) -> String {
    match p {
        Primitive::Uint => format!("expectUint({expr}, {at:?})"),
        Primitive::Int => format!("expectInt({expr}, {at:?})"),
        Primitive::Bool => format!("expectBool({expr}, {at:?})"),
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
            format!("expectNumber({expr}, {at:?})")
        }
        Primitive::Tstr => format!("expectString({expr}, {at:?})"),
        Primitive::Bstr => format!("fromBase64Url(expectString({expr}, {at:?}))"),
        // Any JSON value, as JSON.parse read it (dgtlrift/cddlc#178).
        Primitive::Any => expr.to_owned(),
        Primitive::Null => format!("expectNull({expr}, {at:?})"),
        Primitive::Undefined => "null".into(),
    }
}

// ── CBOR encode helpers ────────────────────────────────────────────────────────

fn emit_ts_encode_value(
    w: &mut IndentWriter,
    ty: &TypeRef,
    expr: &str,
    occ: &Occurrence,
    opts: &CodegenOptions,
) {
    match occ {
        Occurrence::Optional => {
            w.line(&format!("if ({expr} !== undefined) {{"));
            w.indent();
            emit_ts_encode_primitive_or_named(w, ty, expr, opts);
            w.dedent();
            w.line("} else { enc.null(); }");
        }
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            w.line(&format!("enc.startArray({expr}.length);"));
            w.line(&format!("for (const item of {expr}) {{"));
            w.indent();
            emit_ts_encode_primitive_or_named(w, ty, "item", opts);
            w.dedent();
            w.line("}");
            w.line("enc.endArray();");
        }
        Occurrence::Required => {
            emit_ts_encode_primitive_or_named(w, ty, expr, opts);
        }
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

thread_local! {
    /// The enums with a `nil` variant, set for each `generate`.
    static NULLABLE_ENUMS: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
    /// The aliases of `any` or `null` (`BYTE = eb64legacy`, `#6.22(any)`), set
    /// for each `generate`: a required member of one may be null.
    static NULL_ALIASES: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
}

/// Whether an alias's type is `any` or `null`, through tags and aliases.
fn alias_holds_null(ty: &TypeRef, module: &IrModule, depth: usize) -> bool {
    match ty {
        TypeRef::Primitive(p) => matches!(p, Primitive::Any | Primitive::Null),
        TypeRef::Tagged(_, inner) => alias_holds_null(inner, module, depth),
        TypeRef::Named(n) if depth < 16 => {
            matches!(module.get(n), Some(TypeDef::Alias(a)) if alias_holds_null(&a.ty, module, depth + 1))
        }
        _ => false,
    }
}

/// Whether a value of `ty` may be null: a choice of one type and `null`, or
/// an enum with a `nil` variant. A required member of it may be null, so
/// only an absent one is missing (dgtlrift/cddlc#224).
/// The test that an optional map member is there: its key, for a type that
/// may be null (`? gone: nil`, `? x: int / null`), so a null that's there is
/// kept (dgtlrift/cddlc#268); a value that isn't null, for any other type.
fn optional_present(ty: &TypeRef) -> &'static str {
    if may_hold_null(ty) {
        "!== undefined"
    } else {
        "!= null"
    }
}

/// A member whose value may be `null`: a type-or-null, `null`, or `any`
/// (dgtlrift/cddlc#137), so it's missing only when it's `undefined`.
fn may_hold_null(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Primitive(Primitive::Null | Primitive::Any) => true,
        TypeRef::Tagged(_, inner) => may_hold_null(inner),
        TypeRef::Named(n) if NULL_ALIASES.with(|a| a.borrow().contains(n.as_str())) => true,
        _ => is_or_null(ty),
    }
}

fn is_or_null(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Choice(cs) => or_null(cs).is_some(),
        TypeRef::Named(n) => NULLABLE_ENUMS.with(|e| e.borrow().contains(n.as_str())),
        _ => false,
    }
}

fn emit_ts_encode_primitive_or_named(
    w: &mut IndentWriter,
    ty: &TypeRef,
    expr: &str,
    opts: &CodegenOptions,
) {
    match ty {
        TypeRef::Primitive(p) => {
            let call = ts_encode_call(p, expr);
            w.line(&format!("{call};"));
        }
        TypeRef::Named(n) => {
            let ef = encode_fn_name(n);
            w.line(&format!("enc.writeBytes({ef}({expr}));"));
        }
        TypeRef::Tagged(tag, inner) => {
            w.line(&format!("enc.tag({});", tag.0));
            emit_ts_encode_primitive_or_named(w, inner, expr, opts);
        }
        // One type or `null`: null, or the type (dgtlrift/cddlc#224).
        TypeRef::Choice(cs) if or_null(cs).is_some() => {
            w.line(&format!("if ({expr} === null) {{ enc.null(); }} else {{"));
            w.indent();
            emit_ts_encode_primitive_or_named(w, or_null(cs).unwrap(), expr, opts);
            w.dedent();
            w.line("}");
        }
        // A choice with a float alternative: a number is that float (its
        // integers are bigints), written as a float even when it's whole
        // (dgtlrift/cddlc#322).
        TypeRef::Choice(cs)
            if cs
                .iter()
                .any(|c| matches!(c, TypeRef::Primitive(p) if is_float(p))) =>
        {
            w.line(&format!(
                "enc.writeBytes(typeof {expr} === \"number\" ? $encodeFloat({expr}) : $encodeItem({expr}));"
            ));
        }
        // A choice with named types: the alternative that takes the value
        // (RFC 8990's `locator-option / []`, dgtlrift/cddlc#438), else as it
        // is, a primitive (webdriver-bidi's `script.LocalValue / text`,
        // dgtlrift/cddlc#443).
        TypeRef::Choice(cs) if cs.iter().any(|c| matches!(c, TypeRef::Named(_))) => {
            let alts: Vec<String> = cs
                .iter()
                .filter_map(|c| match c {
                    TypeRef::Named(n) => {
                        Some(format!("[{}, {}]", encode_fn_name(n), decode_fn_name(n)))
                    }
                    _ => None,
                })
                .collect();
            w.line(&format!(
                "enc.writeBytes($encodeChoice({expr}, [{}]));",
                alts.join(", ")
            ));
        }
        TypeRef::Choice(_) => {
            w.line(&format!("enc.writeBytes($encodeItem({expr}));"));
        }
    }
}

fn ts_encode_call(p: &Primitive, expr: &str) -> String {
    match p {
        Primitive::Bool => format!("enc.bool({expr})"),
        Primitive::Null | Primitive::Undefined => "enc.null()".into(),
        Primitive::Uint => format!("enc.uint({expr})"),
        Primitive::Int => format!("enc.int({expr})"),
        Primitive::Float16 => format!("enc.float16(Number({expr}))"),
        Primitive::Float32 => format!("enc.float32({expr})"),
        Primitive::Float64 | Primitive::Float => format!("enc.float64({expr})"),
        Primitive::Tstr => format!("enc.text({expr})"),
        Primitive::Bstr => format!("enc.bytes({expr})"),
        // The value cborg decoded, written back (dgtlrift/cddlc#178).
        Primitive::Any => format!("encodeAnyInto(enc, {expr})"),
    }
}

// ── CBOR Convert/decode helpers ───────────────────────────────────────────────

/// Checks of `expr` against `constraints`: in a CBOR decoder (`at`, its path),
/// a `DecodeError` (dgtlrift/cddlc#164); otherwise a `ValidationError`.
fn emit_ts_validation(
    w: &mut IndentWriter,
    constraints: &[Constraint],
    expr: &str,
    field_name: &str,
    json: bool,
    at: Option<&str>,
) {
    for c in constraints {
        if let Some(check) = ts_constraint_check(c, expr, json) {
            let msg = ts_constraint_description(c, json);
            match at {
                Some(at) => w.line(&format!(
                    "if (!({check})) throw $constraint({at}, {}, {expr});",
                    lit(&msg)
                )),
                None => w.line(&format!(
                    "if (!({check})) throw new ValidationError({field_name:?}, {msg:?});"
                )),
            }
        }
    }
}

/// A TypeScript expression of the path of array item `item` (`a[EXPR]`): `at`
/// and its index.
fn at_index(item: &str) -> String {
    let index = item
        .strip_prefix("a[")
        .and_then(|x| x.strip_suffix(']'))
        .unwrap_or("0");
    format!("at + \"[\" + ({index}) + \"]\"")
}

/// A TypeScript expression converting the decoded CBOR value `raw_expr` to
/// `ty`, its type checked; `at` is a TypeScript expression of its path, which
/// an error gives (dgtlrift/cddlc#164).
fn ts_convert_expr(ty: &TypeRef, raw_expr: &str, at: &str, opts: &CodegenOptions) -> String {
    match ty {
        TypeRef::Primitive(p) => ts_convert_primitive(p, raw_expr, at),
        TypeRef::Named(n) => format!("{}({raw_expr}, {at})", from_cbor_fn_name(n)),
        TypeRef::Tagged(tag, inner) => {
            let untagged = format!("$tag({raw_expr}, {}, {at})", tag.0);
            ts_convert_expr(inner, &untagged, at, opts)
        }
        TypeRef::Choice(cs) if cs.iter().all(|c| matches!(c, TypeRef::Primitive(_))) => {
            let alts: Vec<String> = cs
                .iter()
                .map(|c| {
                    format!(
                        "[{}, () => {}]",
                        lit(&cddlc_codegen::cddl_type_text(c)),
                        ts_convert_expr(c, "_c", at, opts)
                    )
                })
                .collect();
            format!(
                "((_c: unknown) => $choice(_c, {at}, {}, [{}]))({raw_expr})",
                lit(&cddlc_codegen::cddl_type_text(ty)),
                alts.join(", ")
            )
        }
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "({raw_expr} === null ? null : {})",
            ts_convert_expr(or_null(cs).unwrap(), raw_expr, at, opts)
        ),
        // Any other choice: the first alternative it decodes as, so a field
        // typed `text / [+ text]` holds a string or an array, not `unknown`.
        TypeRef::Choice(cs) if !cs.is_empty() => {
            let alts: Vec<String> = cs
                .iter()
                .map(|c| {
                    format!(
                        "[{}, () => {}]",
                        lit(&cddlc_codegen::cddl_type_text(c)),
                        ts_convert_expr(c, "_c", at, opts)
                    )
                })
                .collect();
            format!(
                "((_c: unknown) => $choice(_c, {at}, {}, [{}]))({raw_expr})",
                lit(&cddlc_codegen::cddl_type_text(ty)),
                alts.join(", ")
            )
        }
        TypeRef::Choice(_) => format!("{raw_expr} as unknown"),
    }
}

/// `s` as a JavaScript string literal.
fn lit(s: &str) -> String {
    cddlc_codegen::string_literal(s, cddlc_codegen::StringSyntax::JavaScript)
}

/// A TypeScript expression of the path `at` (an expression) with the step of
/// map key `key` after it.
fn at_key(at: &str, key: &cddlc_ir::FieldKey) -> String {
    format!("{at} + {}", lit(&cddlc_codegen::path_step(key, false)))
}

/// A choice of primitives read from `raw_expr`: the first alternative whose
/// converter (each an expression over `_c`) accepts it.
fn choice_expr(raw_expr: &str, alts: &[String], at: &str) -> String {
    let tries: String = alts
        .iter()
        .map(|a| format!("try {{ return {a}; }} catch {{ /* next alternative */ }} "))
        .collect();
    format!(
        "((_c: unknown) => {{ {tries}throw new Error({:?}); }})({raw_expr})",
        format!("{at}: no alternative of the choice matches")
    )
}

fn ts_convert_primitive(p: &Primitive, expr: &str, at: &str) -> String {
    match p {
        Primitive::Uint => format!("$uint({expr}, {at})"),
        Primitive::Int => format!("$int({expr}, {at})"),
        Primitive::Bool => format!("$bool({expr}, {at})"),
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
            format!("$float({expr}, {at})")
        }
        Primitive::Tstr => format!("$text({expr}, {at})"),
        Primitive::Bstr => format!("$bytes({expr}, {at})"),
        Primitive::Any => expr.to_owned(),
        Primitive::Null | Primitive::Undefined => format!("$null({expr}, {at})"),
    }
}

// ── Constraint helpers ────────────────────────────────────────────────────────

fn ts_constraint_check(c: &Constraint, expr: &str, json: bool) -> Option<String> {
    // JSON integers are `number`; CBOR integers are `bigint`.
    let n = if json { "" } else { "n" };
    match c {
        Constraint::SizeExact(n) => Some(format!("{expr}.length === {n}")),
        Constraint::SizeRange { min, max } => match (min, max) {
            (Some(lo), Some(hi)) => Some(format!("{expr}.length >= {lo} && {expr}.length <= {hi}")),
            (Some(lo), None) => Some(format!("{expr}.length >= {lo}")),
            (None, Some(hi)) => Some(format!("{expr}.length <= {hi}")),
            (None, None) => None,
        },
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } => {
            let (ge, le) = (">=", if *inclusive { "<=" } else { "<" });
            match (min, max) {
                (Some(lo), Some(hi)) => Some(format!("{expr} {ge} {lo}{n} && {expr} {le} {hi}{n}")),
                (Some(lo), None) => Some(format!("{expr} {ge} {lo}{n}")),
                (None, Some(hi)) => Some(format!("{expr} {le} {hi}{n}")),
                (None, None) => None,
            }
        }
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } => {
            let (ge, le) = (">=", if *inclusive { "<=" } else { "<" });
            match (min, max) {
                (Some(lo), Some(hi)) => Some(format!("{expr} {ge} {lo}{n} && {expr} {le} {hi}{n}")),
                (Some(lo), None) => Some(format!("{expr} {ge} {lo}{n}")),
                (None, Some(hi)) => Some(format!("{expr} {le} {hi}{n}")),
                (None, None) => None,
            }
        }
        // A byte-string literal: the same bytes, as `===` compares the arrays'
        // identity (dgtlrift/cddlc#142).
        Constraint::Eq(LiteralValue::Bytes(b)) => Some(ts_bytes_eq(expr, b)),
        Constraint::Ne(LiteralValue::Bytes(b)) => Some(format!("!{}", ts_bytes_eq(expr, b))),
        Constraint::Eq(v) => Some(format!("{expr} === {}", ts_literal(v, json))),
        Constraint::Ne(v) => Some(format!("{expr} !== {}", ts_literal(v, json))),
        Constraint::Regexp { hook: Some(h), .. } => Some(format!("{h}({expr})")),
        // `.regexp` (dgtlrift/cddlc#351): all of the text matches, for each
        // pattern `cddlc validate`'s engine can table.
        Constraint::Regexp {
            pattern,
            hook: None,
        } => cddlc_codegen::RegexpDfa::new(pattern).map(|_| {
            format!(
                "new RegExp({}, \"u\").test({expr})",
                cddlc_codegen::string_literal(
                    &format!("^(?:{})$", cddlc_codegen::regexp_for_javascript(pattern)),
                    cddlc_codegen::StringSyntax::JavaScript
                )
            )
        }),
        Constraint::Bits(bits) => Some(format!(
            "cddlBitsOk({expr}, [{}])",
            cddlc_codegen::bits_mask_bytes(bits)
                .iter()
                .map(|b| format!("{b:#04x}"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        _ => None,
    }
}

fn ts_constraint_description(c: &Constraint, json: bool) -> String {
    match c {
        Constraint::SizeExact(n) => format!("length must be {n}"),
        Constraint::SizeRange { min, max } => format!("length out of range ({min:?}..{max:?})"),
        Constraint::ValueRangeInt { min, max, .. } => {
            format!("value out of range ({min:?}..{max:?})")
        }
        Constraint::ValueRangeUint { min, max, .. } => {
            format!("value out of range ({min:?}..{max:?})")
        }
        Constraint::Eq(v) => format!("must equal {}", ts_literal(v, json)),
        Constraint::Ne(v) => format!("must not equal {}", ts_literal(v, json)),
        Constraint::Regexp { pattern, .. } => format!("must match {pattern}"),
        _ => "constraint violated".into(),
    }
}

fn ts_literal(v: &LiteralValue, json: bool) -> String {
    let suffix = if json { "" } else { "n" };
    match v {
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Null => "null".into(),
        LiteralValue::Uint(n) => format!("{n}{suffix}"),
        LiteralValue::Int(n) => format!("{n}{suffix}"),
        LiteralValue::Float(f) => format!("{f}"),
        LiteralValue::Text(s) => format!("{s:?}"),
        LiteralValue::Bytes(b) => format!(
            "new Uint8Array([{}])",
            b.iter()
                .map(|x| format!("{x:#04x}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Whether the `Uint8Array` `expr` holds the bytes `b`.
fn ts_bytes_eq(expr: &str, b: &[u8]) -> String {
    let bytes = b
        .iter()
        .map(|x| format!("{x:#04x}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("({expr} instanceof Uint8Array && {expr}.length === {n} && [{bytes}].every((x, i) => {expr}[i] === x))", n = b.len())
}

// ── `true` / `false` fields ───────────────────────────────────────────────────

/// Checks a decoded boolean against the one value a `true` / `false` field admits.
const BOOL_LITERAL_HELPER: &str = r#"/** A field typed `true` or `false` admits only that one value. */
function expectBoolLiteral<T extends boolean>(v: boolean, want: T, at: string): T {
  if (v !== want) throw new ValidationError(at, `must equal ${want}`);
  return want;
}"#;

/// The value a field typed `true` or `false` must have (dgtlrift/cddlc#15).
fn bool_literal(f: &FieldDef) -> Option<bool> {
    let lit = f.constraints.iter().find_map(|c| match c {
        Constraint::Eq(LiteralValue::Bool(b)) => Some(*b),
        _ => None,
    });
    match (&f.ty, &f.occurrence) {
        (TypeRef::Primitive(Primitive::Bool), Occurrence::Required | Occurrence::Optional) => lit,
        _ => None,
    }
}

fn module_has_bool_literal(module: &IrModule) -> bool {
    module.types.values().any(|def| match def {
        TypeDef::Struct(s) => s.fields.iter().any(|f| bool_literal(f).is_some()),
        _ => false,
    })
}

/// A struct field's TypeScript type: the literal `true` / `false` for a field
/// that admits only that value, else the type of its `TypeRef`.
fn ts_struct_field_type(f: &FieldDef, opts: &CodegenOptions) -> String {
    match bool_literal(f) {
        Some(b) => b.to_string(),
        None => ts_field_type(&f.ty, &f.occurrence, opts),
    }
}

/// Wraps a field's decode expression so a `true` / `false` field rejects the other value.
fn pin_bool_literal(f: &FieldDef, conv: String) -> String {
    match bool_literal(f) {
        Some(b) => format!("expectBoolLiteral({conv}, {b}, {:?})", f.name.as_str()),
        None => conv,
    }
}

/// A roundtrip-test value for a `true` / `false` field: the literal when the
/// field is required, or in the explicit-values test; else absent.
fn bool_literal_value(f: &FieldDef, explicit: bool) -> Option<String> {
    let b = bool_literal(f)?;
    Some(
        if explicit || matches!(f.occurrence, Occurrence::Required) {
            b.to_string()
        } else {
            "undefined".into()
        },
    )
}

// ── TypeScript type helpers ───────────────────────────────────────────────────

/// A table with one entry.
fn ts_map_value(
    m: &MapDef,
    module: &IrModule,
    opts: &CodegenOptions,
    explicit: bool,
    depth: usize,
) -> String {
    let key = ts_test_value(
        &m.key_ty,
        &Occurrence::Required,
        module,
        opts,
        explicit,
        depth + 1,
    );
    let val = ts_test_value(
        &m.val_ty,
        &Occurrence::Required,
        module,
        opts,
        explicit,
        depth + 1,
    );
    format!("new Map([[{key}, {val}]])")
}

fn ts_field_type(ty: &TypeRef, occ: &Occurrence, opts: &CodegenOptions) -> String {
    let base = ts_typeref(ty, opts);
    match occ {
        Occurrence::Optional => base, // field marked with `?` in interface
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => format!("ReadonlyArray<{base}>"),
        Occurrence::Required => base,
    }
}

fn ts_typeref(ty: &TypeRef, opts: &CodegenOptions) -> String {
    match ty {
        TypeRef::Primitive(p) => ts_primitive(p, opts).to_owned(),
        TypeRef::Named(n) => to_pascal_case(n),
        TypeRef::Tagged(_, inner) => ts_typeref(inner, opts),
        TypeRef::Choice(cs) => {
            if cs.is_empty() {
                return "unknown".into();
            }
            cs.iter()
                .map(|c| ts_typeref(c, opts))
                .collect::<Vec<_>>()
                .join(" | ")
        }
    }
}

fn ts_primitive(p: &Primitive, opts: &CodegenOptions) -> &'static str {
    match p {
        Primitive::Bool => "boolean",
        Primitive::Null | Primitive::Undefined => "null",
        Primitive::Uint | Primitive::Int => {
            if opts.is_json() {
                "number"
            } else {
                "bigint"
            }
        }
        Primitive::Float16 | Primitive::Float32 => "number",
        Primitive::Float64 | Primitive::Float => "number",
        Primitive::Tstr => "string",
        Primitive::Bstr => "Uint8Array",
        // The value cborg or JSON.parse decoded (dgtlrift/cddlc#178).
        Primitive::Any => "unknown",
    }
}

// ── Name helpers ──────────────────────────────────────────────────────────────

fn encode_fn_name(name: &str) -> String {
    format!("encode{}", to_pascal_case(name))
}

fn from_cbor_fn_name(name: &str) -> String {
    format!("fromCbor{}", to_pascal_case(name))
}

fn decode_fn_name(name: &str) -> String {
    format!("decode{}", to_pascal_case(name))
}

// ── Test file ─────────────────────────────────────────────────────────────────

/// Whether an alias is a branded type with a `validate<Name>` function: it has
/// constraints or a tag. The alias emitter, its tests and the tests' imports
/// must agree on this (dgtlrift/cddlc#19: a tagged alias's test called an
/// unimported `validate<Name>`).
fn alias_has_validator(a: &AliasDef) -> bool {
    !a.constraints.is_empty() || a.tagged.is_some()
}

fn emit_tests(module: &IrModule, opts: &CodegenOptions) -> String {
    let name = module.name.as_str();
    let mut w = IndentWriter::new(2);

    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.blank();

    // Build import list
    let mut imports: Vec<String> = vec!["ValidationError".into()];
    for (_, def) in &module.types {
        let n = def.name();
        imports.push(to_pascal_case(n));
        imports.push(encode_fn_name(n));
        imports.push(decode_fn_name(n));
        if matches!(def, TypeDef::Alias(a) if alias_has_validator(a)) {
            imports.push(format!("validate{}", to_pascal_case(n)));
        }
        if let TypeDef::Struct(s) = def {
            if !s.more_rests.is_empty() {
                imports.push(wire_order_names(s, module).func);
            }
        }
    }
    imports.dedup();
    w.line(&format!(
        "import {{ {} }} from '../src/{name}.js';",
        imports.join(", ")
    ));
    w.blank();

    for (_, def) in &module.types {
        emit_type_tests(&mut w, def, module, opts);
        w.blank();
    }

    w.finish()
}

fn emit_type_tests(w: &mut IndentWriter, def: &TypeDef, module: &IrModule, opts: &CodegenOptions) {
    match def {
        TypeDef::Struct(s) => emit_struct_tests(w, s, module, opts),
        TypeDef::Enum(e) => emit_enum_tests(w, e, module, opts),
        TypeDef::Alias(a) => emit_alias_tests(w, a, module, opts),
        TypeDef::Array(a) => emit_array_tests(w, a, module, opts),
        TypeDef::Map(m) => emit_map_tests(w, m, module, opts),
    }
}

fn emit_struct_tests(
    w: &mut IndentWriter,
    s: &StructDef,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    let type_name = to_pascal_case(&s.name);
    let fname = encode_fn_name(&s.name);
    let dname = decode_fn_name(&s.name);

    w.line(&format!("describe('{type_name}', () => {{"));
    w.indent();

    w.line("test('roundtrip default values', () => {");
    w.indent();
    w.line(&format!("const original: {type_name} = {{"));
    w.indent();
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        let val = ts_field_value(f, module, opts, false, 0);
        w.line(&format!("{prop}: {val},"));
    }
    if let Some(v) = ts_rest_value(s, module, opts, false, 0) {
        w.line(&format!("{v},"));
    }
    w.dedent();
    w.line("};");
    w.line(&format!("const encoded = {fname}(original);"));
    w.line(&format!("const decoded = {dname}(encoded);"));
    emit_ts_roundtrip_assert(w, s, module);
    w.dedent();
    w.line("});");
    w.blank();

    w.line("test('roundtrip explicit values', () => {");
    w.indent();
    w.line(&format!("const original: {type_name} = {{"));
    w.indent();
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        let val = ts_field_value(f, module, opts, true, 0);
        w.line(&format!("{prop}: {val},"));
    }
    if let Some(v) = ts_rest_value(s, module, opts, true, 0) {
        w.line(&format!("{v},"));
    }
    w.dedent();
    w.line("};");
    w.line(&format!("const encoded = {fname}(original);"));
    w.line(&format!("const decoded = {dname}(encoded);"));
    emit_ts_roundtrip_assert(w, s, module);
    w.dedent();
    w.line("});");

    if let Some(tag) = s.tagged {
        w.blank();
        w.line(&format!("test('encode contains tag {}', () => {{", tag.0));
        w.indent();
        w.line(&format!("const val: {type_name} = {{"));
        w.indent();
        for f in &s.fields {
            let prop = to_snake_case(&f.name);
            let v = ts_field_value(f, module, opts, false, 0);
            w.line(&format!("{prop}: {v},"));
        }
        if let Some(v) = ts_rest_value(s, module, opts, false, 0) {
            w.line(&format!("{v},"));
        }
        w.dedent();
        w.line("};");
        w.line(&format!("const encoded = {fname}(val);"));
        w.line("expect(encoded.length).toBeGreaterThan(0);");
        w.dedent();
        w.line("});");
    }

    w.dedent();
    w.line("});");
}

fn emit_ts_roundtrip_assert(w: &mut IndentWriter, s: &StructDef, module: &IrModule) {
    for f in &s.fields {
        let prop = to_snake_case(&f.name);
        w.line(&format!("expect(decoded.{prop}).toEqual(original.{prop});"));
    }
    for r in s.rest.iter().chain(&s.more_rests) {
        let prop = to_snake_case(&r.name);
        w.line(&format!("expect(decoded.{prop}).toEqual(original.{prop});"));
    }
    // Decoding keeps the order the other entries came in, which comparisons
    // leave out (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() {
        let n = wire_order_names(s, module);
        w.line("expect(decoded).toEqual(original);");
        w.line(&format!(
            "expect({f}(decoded)).toEqual({f}(original));",
            f = n.func
        ));
        w.line(&format!(
            "expect(decoded.{}?.length).toBe({}(decoded).length);",
            n.prop, n.func
        ));
    }
}

/// The `name: value`s of a struct's other entries in a test value: one entry
/// when explicit or when the map needs one, else none. A later computed member
/// gets entries only when it needs them, with keys no member before it takes
/// (dgtlrift/cddlc#136).
fn ts_rest_value(
    s: &StructDef,
    module: &IrModule,
    opts: &CodegenOptions,
    explicit: bool,
    depth: usize,
) -> Option<String> {
    s.rest.as_ref()?;
    let mut parts = Vec::new();
    for (n, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
        let prop = to_snake_case(&r.name);
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if !((n == 0 && explicit) || min > 0) {
            parts.push(format!("{prop}: new Map()"));
            continue;
        }
        let v = ts_test_value(
            &r.val_ty,
            &Occurrence::Required,
            module,
            opts,
            explicit,
            depth + 1,
        );
        let entries: Vec<String> = (0..min.max(1))
            .map(|i| {
                let key = if matches!(r.key_ty, TypeRef::Primitive(Primitive::Tstr)) {
                    lit(&cddlc_codegen::rest_text_key(s, n, i as usize))
                } else {
                    ts_rest_test_key(r, module, opts, n as u64 * 100 + i, explicit, depth)
                };
                format!("[{key}, {v}]")
            })
            .collect();
        parts.push(format!("{prop}: new Map([{}])", entries.join(", ")));
    }
    Some(parts.join(", "))
}

/// A test key for a map's other entries: text, or 1000 + n for an integer key
/// (-1000 - n when only negative ones fit); the first one is its type's own
/// test value (dgtlrift/cddlc#181).
fn ts_rest_test_key(
    r: &cddlc_ir::MapRest,
    module: &IrModule,
    opts: &CodegenOptions,
    n: u64,
    explicit: bool,
    depth: usize,
) -> String {
    // A choice of text and integers takes text no member has too (RFC 9581's
    // `* (int/tstr) => any`, whose `-1` is a member's key, dgtlrift/cddlc#435).
    let choice_text = matches!(&r.key_ty, TypeRef::Choice(cs)
        if cs.iter().any(|c| matches!(c, TypeRef::Primitive(Primitive::Tstr))));
    if rest_text(r) || choice_text {
        return if n == 0 {
            "'other-key'".to_owned()
        } else {
            format!("'other-key-{n}'")
        };
    }
    let own = || {
        ts_test_value(
            &r.key_ty,
            &Occurrence::Required,
            module,
            opts,
            explicit,
            depth + 1,
        )
    };
    if n == 0 {
        return own();
    }
    match &r.key_ty {
        TypeRef::Primitive(Primitive::Uint | Primitive::Int) => format!("{}n", 1000 + n),
        TypeRef::Named(name) => match module.get(name) {
            Some(TypeDef::Alias(a))
                if matches!(a.ty, TypeRef::Primitive(Primitive::Int | Primitive::Uint)) =>
            {
                let k = if negative_only(&a.constraints) {
                    format!("{}n", -1000 - n as i64)
                } else {
                    format!("{}n", 1000 + n)
                };
                if alias_has_validator(a) {
                    format!("validate{}({k})", to_pascal_case(name))
                } else {
                    k
                }
            }
            _ => own(),
        },
        _ => own(),
    }
}

/// A test value for one enum variant.
fn ts_enum_variant_value(
    e: &EnumDef,
    v: &EnumVariant,
    module: &IrModule,
    opts: &CodegenOptions,
    depth: usize,
) -> String {
    let type_name = to_pascal_case(&e.name);
    let vname = to_pascal_case(&v.name);
    let n = if opts.is_json() { "" } else { "n" };
    match &v.ty {
        _ if is_unit_variant(v) => format!("{{ kind: {vname:?} }} as {type_name}"),
        TypeRef::Primitive(Primitive::Tstr) => {
            format!("{{ kind: {vname:?}, value: 'hello' }} as {type_name}")
        }
        TypeRef::Primitive(Primitive::Uint) => {
            format!("{{ kind: {vname:?}, value: 42{n} }} as {type_name}")
        }
        TypeRef::Primitive(Primitive::Int) => {
            format!("{{ kind: {vname:?}, value: -1{n} }} as {type_name}")
        }
        TypeRef::Primitive(Primitive::Bool) => {
            format!("{{ kind: {vname:?}, value: false }} as {type_name}")
        }
        TypeRef::Primitive(Primitive::Bstr) => {
            format!("{{ kind: {vname:?}, value: new Uint8Array([1, 2]) }} as {type_name}")
        }
        // 1.5 is exact in every float width, so it roundtrips through a float32.
        TypeRef::Primitive(
            Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float,
        ) => format!("{{ kind: {vname:?}, value: 1.5 }} as {type_name}"),
        // An item no other variant takes, `[1, "a"]` (dgtlrift/cddlc#178).
        TypeRef::Primitive(Primitive::Any) => {
            format!("{{ kind: {vname:?}, value: [1, 'a'] }} as {type_name}")
        }
        // A variant of a named type holds a value of it (dgtlrift/cddlc#102).
        TypeRef::Named(n) => format!(
            "{{ kind: {vname:?}, value: {} }} as {type_name}",
            ts_named_value(n, module, opts, false, depth + 1)
        ),
        _ => format!("{{ kind: {vname:?} }} as {type_name}"),
    }
}

fn emit_enum_tests(w: &mut IndentWriter, e: &EnumDef, module: &IrModule, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&e.name);
    let fname = encode_fn_name(&e.name);
    let dname = decode_fn_name(&e.name);

    w.line(&format!("describe('{type_name}', () => {{"));
    w.indent();

    for v in &e.variants {
        let vname = to_pascal_case(&v.name);
        let construct = ts_enum_variant_value(e, v, module, opts, 0);
        w.line(&format!("test('roundtrip {vname}', () => {{"));
        w.indent();
        w.line(&format!("const original: {type_name} = {construct};"));
        w.line(&format!("const decoded = {dname}({fname}(original));"));
        // A map variant with the same members as an earlier one decodes as
        // that one, to the same encoding (dgtlrift/cddlc#192).
        if cddlc_codegen::decodes_as_earlier(e, v, module) {
            w.line(&format!(
                "expect({fname}(decoded)).toEqual({fname}(original));"
            ));
        } else {
            w.line("expect(decoded).toEqual(original);");
        }
        w.dedent();
        w.line("});");
    }

    // An integer none of the literals names must not decode, unless some
    // variant takes any integer.
    let lits: Vec<String> = e.variants.iter().filter_map(int_literal).collect();
    let takes_any_int = e.variants.iter().any(|v| {
        matches!(&v.ty, TypeRef::Primitive(Primitive::Uint | Primitive::Int))
            && int_literal(v).is_none()
    });
    if !lits.is_empty() && !takes_any_int && e.tagged.is_none() {
        if let Some(other) = (0u8..24).find(|k| !lits.contains(&k.to_string())) {
            let bytes = if opts.is_json() {
                format!("new TextEncoder().encode('{other}')")
            } else {
                // A CBOR unsigned integer below 24 is the one byte itself.
                format!("new Uint8Array([{other}])")
            };
            w.line("test('rejects an integer no variant names', () => {");
            w.indent();
            w.line(&format!("expect(() => {dname}({bytes})).toThrow();"));
            w.dedent();
            w.line("});");
        }
    }

    w.dedent();
    w.line("});");
}

fn emit_alias_tests(w: &mut IndentWriter, a: &AliasDef, module: &IrModule, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&a.name);
    let fname = encode_fn_name(&a.name);
    let dname = decode_fn_name(&a.name);

    w.line(&format!("describe('{type_name}', () => {{"));
    w.indent();

    let valid_val = ts_valid_constrained_value(&a.constraints, &a.ty, module, opts, 0);
    w.line("test('roundtrip valid value', () => {");
    w.indent();
    if !alias_has_validator(a) {
        w.line(&format!("const original = {valid_val};"));
        w.line(&format!("const decoded = {dname}({fname}(original));"));
        w.line("expect(decoded).toEqual(original);");
    } else {
        w.line(&format!(
            "const original = validate{type_name}({valid_val});"
        ));
        w.line(&format!("const decoded = {dname}({fname}(original));"));
        w.line("expect(decoded).toEqual(original);");
    }
    w.dedent();
    w.line("});");

    // Only when the validator checks something (`.bits` isn't checked yet).
    if a.constraints
        .iter()
        .any(|c| ts_constraint_check(c, "v", opts.is_json()).is_some())
    {
        w.blank();
        let bad_val = ts_invalid_constrained_value(&a.constraints, &a.ty, opts);
        w.line("test('rejects invalid value', () => {");
        w.indent();
        w.line(&format!(
            "expect(() => validate{type_name}({bad_val})).toThrow(ValidationError);"
        ));
        w.dedent();
        w.line("});");
    }

    w.dedent();
    w.line("});");
}

fn emit_array_tests(w: &mut IndentWriter, a: &ArrayDef, module: &IrModule, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&a.name);
    let fname = encode_fn_name(&a.name);
    let dname = decode_fn_name(&a.name);

    w.line(&format!("describe('{type_name}', () => {{"));
    w.indent();

    // The items it needs, when it can't be empty (`[+ int]`; dgtlrift/cddlc#505).
    if cddlc_codegen::may_be_empty(&a.occurrence) {
        w.line("test('roundtrip empty array', () => {");
        w.indent();
        w.line(&format!("const original: {type_name} = [];"));
    } else {
        w.line("test('roundtrip the items it needs', () => {");
        w.indent();
        w.line(&format!(
            "const original: {type_name} = {};",
            ts_needed_items(a, module, opts, 1)
        ));
    }
    w.line(&format!("const decoded = {dname}({fname}(original));"));
    w.line("expect(decoded).toEqual(original);");
    w.dedent();
    w.line("});");

    w.dedent();
    w.line("});");
}

/// A test value of an array with the fewest items it needs.
fn ts_needed_items(a: &ArrayDef, module: &IrModule, opts: &CodegenOptions, depth: usize) -> String {
    let item = ts_valid_constrained_value(&[], &a.element, module, opts, depth + 1);
    let count = cddlc_codegen::fill_count(&a.occurrence, 0) as usize;
    format!("[{}]", vec![item; count].join(", "))
}

fn emit_map_tests(w: &mut IndentWriter, m: &MapDef, module: &IrModule, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&m.name);
    let fname = encode_fn_name(&m.name);
    let dname = decode_fn_name(&m.name);

    w.line(&format!("describe('{type_name}', () => {{"));
    w.indent();
    // Not when it needs entries (`{ + tstr => tstr }`; dgtlrift/cddlc#505).
    if cddlc_codegen::may_be_empty(&m.occurrence) {
        w.line("test('roundtrip empty map', () => {");
        w.indent();
        w.line(&format!("const original: {type_name} = new Map();"));
        w.line(&format!("const decoded = {dname}({fname}(original));"));
        w.line("expect(decoded).toEqual(original);");
        w.dedent();
        w.line("});");
        w.blank();
    }
    w.line("test('roundtrip one entry', () => {");
    w.indent();
    w.line(&format!(
        "const original: {type_name} = {};",
        ts_map_value(m, module, opts, true, 1)
    ));
    w.line(&format!("const decoded = {dname}({fname}(original));"));
    w.line("expect(decoded).toEqual(original);");
    w.dedent();
    w.line("});");
    w.dedent();
    w.line("});");
}

// ── Test value helpers ────────────────────────────────────────────────────────

/// Nesting depth past which a named type's test value falls back to `{} as T`,
/// so a recursive schema can't recurse forever.
const MAX_FIXTURE_DEPTH: usize = 4;

/// A roundtrip-test value for a struct field.
fn ts_field_value(
    f: &FieldDef,
    module: &IrModule,
    opts: &CodegenOptions,
    explicit: bool,
    depth: usize,
) -> String {
    // A required member pinned to a text or integer literal (`type: "start"`) holds it.
    if f.occurrence.is_required() {
        if let Some(lit) = f.constraints.iter().find_map(|c| match c {
            Constraint::Eq(
                v @ (LiteralValue::Text(_) | LiteralValue::Uint(_) | LiteralValue::Int(_)),
            ) => Some(v),
            _ => None,
        }) {
            return ts_literal(lit, opts.is_json());
        }
        if let (Some(v), true) = (ts_bits_value(&f.constraints, &f.ty, opts), explicit) {
            return v;
        }
        // Text its `.regexp` takes (dgtlrift/cddlc#351).
        if matches!(f.ty, TypeRef::Primitive(Primitive::Tstr)) {
            if let Some(t) = cddlc_codegen::regexp_text_sample(&f.constraints) {
                return cddlc_codegen::string_literal(&t, cddlc_codegen::StringSyntax::JavaScript);
            }
        }
        // An integer inside its bounds, when 0 isn't (RFC 9171's
        // `block-number: (uint .gt 1)`, dgtlrift/cddlc#440).
        if let (TypeRef::Primitive(p @ (Primitive::Uint | Primitive::Int)), false) =
            (&f.ty, explicit)
        {
            let n = if opts.is_json() { "" } else { "n" };
            match cddlc_codegen::constrained_sample(p, &f.constraints) {
                Some(cddlc_codegen::SampleValue::Uint(v)) if v != 0 => return format!("{v}{n}"),
                Some(cddlc_codegen::SampleValue::Int(v)) if v != 0 => return format!("{v}{n}"),
                _ => {}
            }
        }
    }
    bool_literal_value(f, explicit)
        .unwrap_or_else(|| ts_test_value(&f.ty, &f.occurrence, module, opts, explicit, depth))
}

/// A value `.bits` allows, with every allowed bit set (dgtlrift/cddlc#107).
fn ts_bits_value(
    constraints: &[Constraint],
    ty: &TypeRef,
    opts: &CodegenOptions,
) -> Option<String> {
    let bits = constraints.iter().find_map(|c| match c {
        Constraint::Bits(b) => Some(b),
        _ => None,
    })?;
    match ty {
        TypeRef::Primitive(Primitive::Uint) => {
            let m = cddlc_codegen::bits_mask_u64(bits);
            Some(if opts.is_json() {
                format!("{}", m.min(1 << 53))
            } else {
                format!("{m:#x}n")
            })
        }
        TypeRef::Primitive(Primitive::Bstr) => Some(format!(
            "new Uint8Array([{}])",
            cddlc_codegen::bits_mask_bytes(bits)
                .iter()
                .map(|b| format!("{b:#04x}"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        _ => None,
    }
}

/// A value `.bits` rejects: the lowest bit it doesn't allow.
fn ts_bits_invalid(
    constraints: &[Constraint],
    ty: &TypeRef,
    opts: &CodegenOptions,
) -> Option<String> {
    let bits = constraints.iter().find_map(|c| match c {
        Constraint::Bits(b) => Some(b),
        _ => None,
    })?;
    let bad = (0u64..64).find(|b| !bits.contains(b))?;
    match ty {
        TypeRef::Primitive(Primitive::Uint) if opts.is_json() && bad < 53 => {
            Some(format!("{} as any", 1u64 << bad))
        }
        TypeRef::Primitive(Primitive::Uint) if !opts.is_json() => {
            Some(format!("{:#x}n as any", 1u64 << bad))
        }
        TypeRef::Primitive(Primitive::Bstr) => {
            let mut b = vec![0u8; bad as usize / 8 + 1];
            b[bad as usize / 8] = 1 << (bad % 8);
            Some(format!(
                "new Uint8Array([{}]) as any",
                b.iter()
                    .map(|x| format!("{x:#04x}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
        _ => None,
    }
}

/// A roundtrip-test value of a type: zero-ish values, or (`explicit`) non-default ones.
fn ts_test_value(
    ty: &TypeRef,
    occ: &Occurrence,
    module: &IrModule,
    opts: &CodegenOptions,
    explicit: bool,
    depth: usize,
) -> String {
    let n = if opts.is_json() { "" } else { "n" };
    match occ {
        Occurrence::Optional => "undefined".into(),
        // As many items as the member needs (`+`: one; dgtlrift/cddlc#134).
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            let item = ts_test_value(ty, &Occurrence::Required, module, opts, explicit, depth);
            let items: Vec<String> = (0..cddlc_codegen::repeat_bounds(occ).0)
                .map(|_| item.clone())
                .collect();
            format!("[{}]", items.join(", "))
        }
        Occurrence::Required => match ty {
            TypeRef::Primitive(Primitive::Uint) if explicit => format!("42{n}"),
            TypeRef::Primitive(Primitive::Int) if explicit => format!("-1{n}"),
            TypeRef::Primitive(Primitive::Uint | Primitive::Int) => format!("0{n}"),
            TypeRef::Primitive(Primitive::Bool) => explicit.to_string(),
            // 1.5 is exact in every float width, so it roundtrips through a float32.
            TypeRef::Primitive(Primitive::Float32 | Primitive::Float16) if explicit => "1.5".into(),
            TypeRef::Primitive(Primitive::Float64 | Primitive::Float) if explicit => "3.14".into(),
            TypeRef::Primitive(
                Primitive::Float32 | Primitive::Float16 | Primitive::Float64 | Primitive::Float,
            ) => "0".into(),
            TypeRef::Primitive(Primitive::Tstr) if explicit => "'hello'".into(),
            TypeRef::Primitive(Primitive::Tstr) => "''".into(),
            TypeRef::Primitive(Primitive::Bstr) if explicit => {
                "new Uint8Array([0x01, 0x02])".into()
            }
            TypeRef::Primitive(Primitive::Bstr) => "new Uint8Array()".into(),
            // An item that isn't a byte string (dgtlrift/cddlc#178), or `null`.
            TypeRef::Primitive(Primitive::Any) if explicit => "[1, 'a']".into(),
            TypeRef::Primitive(Primitive::Any) => "null".into(),
            TypeRef::Primitive(Primitive::Null | Primitive::Undefined) => "null".into(),
            TypeRef::Named(name) => ts_named_value(name, module, opts, explicit, depth),
            // A tagged member (`timestamp: #6.1(uint)`) holds its inner type's value.
            TypeRef::Tagged(_, inner) => ts_test_value(inner, occ, module, opts, explicit, depth),
            // A choice's first alternative (null isn't a value of it).
            TypeRef::Choice(cs) if !cs.is_empty() => {
                ts_test_value(&cs[0], occ, module, opts, explicit, depth)
            }
            _ => "null".into(),
        },
    }
}

/// A test value of a named type, built from its definition.
fn ts_named_value(
    name: &str,
    module: &IrModule,
    opts: &CodegenOptions,
    explicit: bool,
    depth: usize,
) -> String {
    let type_name = to_pascal_case(name);
    let fallback = format!("{{}} as {type_name}");
    // A variant of an enum that doesn't nest (`link = next / null`;
    // dgtlrift/cddlc#224).
    let flat = |e: &EnumDef| {
        e.variants
            .iter()
            .find(|v| !matches!(v.ty, TypeRef::Named(_)))
            .map(|v| ts_enum_variant_value(e, v, module, opts, depth + 1))
    };
    // An alias goes on to what it names (`IDREFType = IDtype`): `{}` isn't text.
    // So does a type that doesn't hold itself (dgtlrift/cddlc#445).
    if depth >= MAX_FIXTURE_DEPTH
        && !matches!(module.get(name), Some(TypeDef::Alias(_)))
        && cddlc_codegen::reaches_itself(name, module)
    {
        // Where the nesting stops: an enum's variant that doesn't nest, an
        // empty array.
        return match module.get(name) {
            Some(TypeDef::Enum(e)) => flat(e)
                .or_else(|| shallow_enum_value(e, module, opts, depth, 3))
                .unwrap_or(fallback),
            Some(TypeDef::Array(_)) => "[]".into(),
            // A table is an empty `Map`, not `{}` (dgtlrift/cddlc#442).
            Some(TypeDef::Map(_)) => "new Map()".into(),
            Some(TypeDef::Struct(s)) => {
                shallow_struct_value(s, module, opts, depth, 3).unwrap_or(fallback)
            }
            _ => fallback,
        };
    }
    match module.get(name) {
        Some(TypeDef::Struct(s)) => {
            let fields: Vec<String> = s
                .fields
                .iter()
                .map(|f| {
                    format!(
                        "{}: {}",
                        to_snake_case(&f.name),
                        ts_field_value(f, module, opts, explicit, depth + 1)
                    )
                })
                .chain(ts_rest_value(s, module, opts, explicit, depth + 1))
                .collect();
            format!("{{ {} }}", fields.join(", "))
        }
        // Its first variant, or one that doesn't nest where a named one
        // would stop the nesting: its value is two levels on.
        Some(TypeDef::Enum(e)) if depth + 2 >= MAX_FIXTURE_DEPTH => flat(e)
            .or_else(|| {
                e.variants
                    .first()
                    .map(|v| ts_enum_variant_value(e, v, module, opts, depth + 1))
            })
            .unwrap_or(fallback),
        Some(TypeDef::Enum(e)) => e
            .variants
            .first()
            .map(|v| ts_enum_variant_value(e, v, module, opts, depth + 1))
            .unwrap_or(fallback),
        Some(TypeDef::Alias(a)) => {
            let inner = ts_valid_constrained_value(&a.constraints, &a.ty, module, opts, depth + 1);
            if alias_has_validator(a) {
                format!("validate{type_name}({inner})")
            } else {
                inner
            }
        }
        // The items it needs (`[+ int]`; dgtlrift/cddlc#505).
        Some(TypeDef::Array(a)) => ts_needed_items(a, module, opts, depth),
        Some(TypeDef::Map(m)) => ts_map_value(m, module, opts, explicit, depth),
        None => fallback,
    }
}

/// A struct's value where the nesting stops, when each required member can be
/// one that doesn't nest (an empty array, a scalar, a struct of such, a few
/// levels on): `{}` would leave them out, and encoding them fails.
/// A choice whose variants are all named types, where the nesting stops: its
/// first variant that's a record that doesn't hold itself, built shallow
/// (webdriver-bidi's `script.RemoteValue` is its `UndefinedValue`,
/// dgtlrift/cddlc#443).
fn shallow_enum_value(
    e: &EnumDef,
    module: &IrModule,
    opts: &CodegenOptions,
    depth: usize,
    levels: usize,
) -> Option<String> {
    e.variants.iter().find_map(|v| {
        let TypeRef::Named(m) = &v.ty else {
            return None;
        };
        let Some(TypeDef::Struct(inner)) = module.get(m) else {
            return None;
        };
        if cddlc_codegen::reaches_itself(m, module) {
            return None;
        }
        let val = shallow_struct_value(inner, module, opts, depth, levels)?;
        Some(format!(
            "{{ kind: {:?}, value: {val} }} as {}",
            to_pascal_case(&v.name),
            to_pascal_case(&e.name)
        ))
    })
}

fn shallow_struct_value(
    s: &StructDef,
    module: &IrModule,
    opts: &CodegenOptions,
    depth: usize,
    levels: usize,
) -> Option<String> {
    // A computed member that may be empty is an empty `Map` (RFC 9052's
    // `header_map`, `* label => values`; dgtlrift/cddlc#505).
    let rest_empty = s
        .rest
        .iter()
        .all(|r| cddlc_ir::member_bounds(&r.occurrence).0 == 0);
    if !s.more_rests.is_empty() || !rest_empty || levels == 0 {
        return None;
    }
    let mut members = Vec::new();
    for f in &s.fields {
        if matches!(f.occurrence, Occurrence::Optional) {
            continue;
        }
        let value = if f.occurrence.is_repeated() {
            "[]".to_owned()
        } else {
            match &f.ty {
                TypeRef::Primitive(_) => ts_field_value(f, module, opts, false, depth + 1),
                TypeRef::Named(n) => match module.get(n) {
                    Some(TypeDef::Array(_)) => "[]".to_owned(),
                    // A table is empty (RFC 8927's `properties: { + tstr =>
                    // schema }`, dgtlrift/cddlc#442).
                    Some(TypeDef::Map(_)) => "new Map()".to_owned(),
                    Some(TypeDef::Struct(inner)) => {
                        shallow_struct_value(inner, module, opts, depth + 1, levels - 1)?
                    }
                    Some(TypeDef::Alias(_)) => ts_field_value(f, module, opts, false, depth + 1),
                    Some(TypeDef::Enum(e))
                        if e.variants
                            .iter()
                            .any(|v| !matches!(v.ty, TypeRef::Named(_))) =>
                    {
                        ts_field_value(f, module, opts, false, depth + 1)
                    }
                    // Every variant a named type: the first record that
                    // doesn't hold itself, built shallow (webdriver-bidi's
                    // `result: script.RemoteValue` is its `UndefinedValue`,
                    // dgtlrift/cddlc#443).
                    Some(TypeDef::Enum(e)) => {
                        shallow_enum_value(e, module, opts, depth + 1, levels - 1)?
                    }
                    _ => return None,
                },
                // A type or null: null, which doesn't nest
                // (webdriver-bidi's `children: browsingContext.InfoList /
                // null`, dgtlrift/cddlc#443).
                TypeRef::Choice(cs) if or_null(cs).is_some() => "null".to_owned(),
                _ => return None,
            }
        };
        members.push(format!("{}: {value}", to_snake_case(&f.name)));
    }
    if let Some(r) = &s.rest {
        members.push(format!("{}: new Map()", to_snake_case(&r.name)));
    }
    Some(format!(
        "{{ {} }} as {}",
        members.join(", "),
        to_pascal_case(&s.name)
    ))
}

fn ts_valid_constrained_value(
    constraints: &[Constraint],
    ty: &TypeRef,
    module: &IrModule,
    opts: &CodegenOptions,
    depth: usize,
) -> String {
    if let Some(v) = ts_bits_value(constraints, ty, opts) {
        return v;
    }
    for c in constraints {
        match c {
            // A value pinned to a literal (`40 .plus 2`; dgtlrift/cddlc#86).
            Constraint::Eq(lit) => return ts_literal(lit, opts.is_json()),
            Constraint::SizeExact(n) => match ty {
                TypeRef::Primitive(Primitive::Tstr) => return format!("'a'.repeat({})", n),
                TypeRef::Primitive(Primitive::Bstr) => return format!("new Uint8Array({})", n),
                _ => {}
            },
            // The shortest size allowed (`tstr .size (1..16)`: "a").
            Constraint::SizeRange { min, .. } => {
                let n = min.unwrap_or(0);
                match ty {
                    TypeRef::Primitive(Primitive::Tstr) => return format!("'a'.repeat({n})"),
                    TypeRef::Primitive(Primitive::Bstr) => return format!("new Uint8Array({n})"),
                    _ => {}
                }
            }
            // The least allowed, or the most when only that is given and it's
            // negative (`nint`: -1).
            Constraint::ValueRangeInt { min, max, .. } => {
                if let Some(v) = min.or(max.filter(|hi| *hi < 0)) {
                    return if opts.is_json() {
                        format!("{v}")
                    } else {
                        format!("{v}n")
                    };
                }
            }
            Constraint::ValueRangeUint { min, .. } => {
                if let Some(lo) = min {
                    return if opts.is_json() {
                        format!("{lo}")
                    } else {
                        format!("{lo}n")
                    };
                }
            }
            // Text its `.regexp` takes (dgtlrift/cddlc#437).
            Constraint::Regexp { .. } if matches!(ty, TypeRef::Primitive(Primitive::Tstr)) => {
                if let Some(t) = cddlc_codegen::regexp_text_sample(constraints) {
                    return cddlc_codegen::string_literal(
                        &t,
                        cddlc_codegen::StringSyntax::JavaScript,
                    );
                }
            }
            _ => {}
        }
    }
    ts_test_value(ty, &Occurrence::Required, module, opts, false, depth)
}

fn ts_invalid_constrained_value(
    constraints: &[Constraint],
    ty: &TypeRef,
    opts: &CodegenOptions,
) -> String {
    if let Some(v) = ts_bits_invalid(constraints, ty, opts) {
        return v;
    }
    for c in constraints {
        match c {
            Constraint::SizeExact(n) => match ty {
                TypeRef::Primitive(Primitive::Tstr) => {
                    return format!("'a'.repeat({} + 1) as any", n)
                }
                TypeRef::Primitive(Primitive::Bstr) => {
                    return format!("new Uint8Array({} + 1) as any", n)
                }
                _ => {}
            },
            // One shorter than allowed, or else one longer.
            Constraint::SizeRange { min, max } => {
                let out = min
                    .filter(|lo| *lo > 0)
                    .map(|lo| lo - 1)
                    .or(max.map(|hi| hi + 1));
                if let Some(n) = out {
                    match ty {
                        TypeRef::Primitive(Primitive::Tstr) => {
                            return format!("'a'.repeat({n}) as any")
                        }
                        TypeRef::Primitive(Primitive::Bstr) => {
                            return format!("new Uint8Array({n}) as any")
                        }
                        _ => {}
                    }
                }
            }
            // Just below the lower bound, or else just above the upper one
            // (`null` passes `val <= 100n`, as JavaScript compares it as 0).
            Constraint::ValueRangeInt {
                min,
                max,
                inclusive,
            } => {
                let out = min
                    .map(|lo| lo as i128 - 1)
                    .or(max.map(|hi| hi as i128 + i128::from(*inclusive)));
                if let Some(v) = out {
                    return format!("{v}{} as any", if opts.is_json() { "" } else { "n" });
                }
            }
            Constraint::ValueRangeUint {
                min,
                max,
                inclusive,
            } => {
                let out = min
                    .filter(|lo| *lo > 0)
                    .map(|lo| lo as i128 - 1)
                    .or(max.map(|hi| hi as i128 + i128::from(*inclusive)));
                if let Some(v) = out {
                    return format!("{v}{} as any", if opts.is_json() { "" } else { "n" });
                }
            }
            // Text its `.regexp` rejects: `null` is tested as "null", which a
            // pattern may take.
            Constraint::Regexp { .. } if matches!(ty, TypeRef::Primitive(Primitive::Tstr)) => {
                if let Some(t) = cddlc_codegen::regexp_text_mismatch(constraints) {
                    return cddlc_codegen::string_literal(
                        &t,
                        cddlc_codegen::StringSyntax::JavaScript,
                    );
                }
            }
            _ => {}
        }
    }
    "null as any".into()
}
