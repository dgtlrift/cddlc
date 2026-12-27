//! The validation walk: match a decoded [`Value`] against a resolved
//! [`cddlc_ir::IrModule`], producing a list of [`ValidationError`]s.

use base64::Engine as _;

use cddlc_ir::{
    CborTag, Constraint, FieldDef, FieldKey, IrModule, LiteralValue, Occurrence, Primitive,
    StructEncoding, TextEncoding, TypeDef, TypeRef,
};

use crate::error::{PathSeg, ValidationError};
use crate::value::Value;

/// Recursive descent limit — a defensive guard against pathologically deep
/// (or malicious) input, since a validator sits at a trust boundary.
const MAX_DEPTH: usize = 128;

pub fn validate_named(
    module: &IrModule,
    type_name: &str,
    value: &Value,
    require_tags: bool,
) -> Result<(), Vec<ValidationError>> {
    if type_name.is_empty() {
        return Err(vec![ValidationError::new(
            vec![],
            "no root type: the schema defines no rules, or none was given via --type",
        )]);
    }
    let Some(def) = module.get(type_name) else {
        return Err(vec![ValidationError::new(
            vec![],
            format!("unknown type '{type_name}' (not defined in this schema)"),
        )]);
    };

    let mut ctx = Ctx {
        module,
        errors: Vec::new(),
        depth: 0,
        require_tags,
    };
    let mut path = Vec::new();
    ctx.check_def(def, value, &mut path);
    if ctx.errors.is_empty() {
        Ok(())
    } else {
        Err(ctx.errors)
    }
}

/// Whether `value` is a `ty` meeting `constraints` (CBOR: tags required):
/// which alternative of a choice a value is (dgtlrift/cddlc#281).
pub fn matches(module: &IrModule, ty: &TypeRef, constraints: &[Constraint], value: &Value) -> bool {
    let mut ctx = Ctx {
        module,
        errors: Vec::new(),
        depth: 0,
        require_tags: true,
    };
    let mut path = Vec::new();
    ctx.check_typeref(ty, value, &mut path);
    ctx.check_constraints(constraints, ty, value, &mut path);
    ctx.errors.is_empty()
}

/// Whether a computed member's key `k` meets its text key's `.regexp` and
/// `.size` (dgtlrift/cddlc#136): one that breaks them goes to a later member.
pub(crate) fn key_meets(module: &IrModule, r: &cddlc_ir::MapRest, k: &Value) -> bool {
    r.key_constraints.is_empty()
        || matches(
            module,
            &TypeRef::Primitive(cddlc_ir::Primitive::Tstr),
            &r.key_constraints,
            k,
        )
}

struct Ctx<'m> {
    module: &'m IrModule,
    errors: Vec<ValidationError>,
    depth: usize,
    /// CBOR input: a tagged type requires its tag.
    require_tags: bool,
}

impl<'m> Ctx<'m> {
    fn err(&mut self, path: &[PathSeg], message: impl Into<String>) {
        self.errors
            .push(ValidationError::new(path.to_vec(), message.into()));
    }

    /// Run `f` in a fresh, isolated error-collecting context (used to try one
    /// alternative of a type choice / enum variant without polluting the
    /// caller's error list on failure).
    fn try_check(&self, tr: &TypeRef, value: &Value, path: &[PathSeg]) -> Vec<ValidationError> {
        let mut sub = Ctx {
            module: self.module,
            errors: Vec::new(),
            depth: self.depth,
            require_tags: self.require_tags,
        };
        let mut p = path.to_vec();
        sub.check_typeref(tr, value, &mut p);
        sub.errors
    }

    /// Like [`Self::try_check`], but also applies an enum variant's own
    /// constraints (the literal value that discriminates it from sibling
    /// variants sharing the same underlying primitive — see [`cddlc_ir::EnumVariant`]).
    fn try_check_variant(
        &self,
        variant: &cddlc_ir::EnumVariant,
        value: &Value,
        path: &[PathSeg],
    ) -> Vec<ValidationError> {
        let mut sub = Ctx {
            module: self.module,
            errors: Vec::new(),
            depth: self.depth,
            require_tags: self.require_tags,
        };
        let mut p = path.to_vec();
        sub.check_typeref(&variant.ty, value, &mut p);
        sub.check_constraints(&variant.constraints, &variant.ty, value, &mut p);
        sub.errors
    }

    fn guard_depth(&mut self, path: &[PathSeg]) -> bool {
        if self.depth >= MAX_DEPTH {
            self.err(
                path,
                format!("exceeded maximum nesting depth ({MAX_DEPTH})"),
            );
            return false;
        }
        self.depth += 1;
        true
    }

    // ── Type definitions ─────────────────────────────────────────────────

    fn check_def(&mut self, def: &TypeDef, value: &Value, path: &mut Vec<PathSeg>) {
        if !self.guard_depth(path) {
            return;
        }
        match def {
            TypeDef::Struct(s) => {
                if let Some(payload) = self.unwrap_tag(s.tagged, value, path) {
                    match s.encoding {
                        StructEncoding::Map => self.check_struct(s, payload, path),
                        StructEncoding::Array => {
                            self.check_record(&s.fields, &s.name, payload, path)
                        }
                    }
                }
            }
            TypeDef::Enum(e) => {
                if let Some(payload) = self.unwrap_tag(e.tagged, value, path) {
                    self.check_enum(&e.variants, &e.name, payload, path);
                }
            }
            TypeDef::Array(a) => {
                if let Some(payload) = self.unwrap_tag(a.tagged, value, path) {
                    if a.flat {
                        self.check_flat_array(a, payload, path);
                    } else {
                        self.check_array(&a.element, &a.occurrence, &a.name, payload, path);
                    }
                }
            }
            TypeDef::Map(m) => {
                if let Some(payload) = self.unwrap_tag(m.tagged, value, path) {
                    self.check_map(m, payload, path);
                }
            }
            TypeDef::Alias(a) => {
                if let Some(payload) = self.unwrap_tag(a.tagged, value, path) {
                    self.check_typeref(&a.ty, payload, path);
                    self.check_constraints(&a.constraints, &a.ty, payload, path);
                }
            }
        }
        self.depth -= 1;
    }

    fn check_struct(&mut self, s: &cddlc_ir::StructDef, value: &Value, path: &mut Vec<PathSeg>) {
        let (fields, rest, name) = (&s.fields[..], s.rest.as_ref(), s.name.as_str());
        let Value::Map(entries) = value else {
            self.err(
                path,
                format!(
                    "expected a map for struct '{name}', found {}",
                    kind_name(value)
                ),
            );
            return;
        };

        for field in fields {
            match entries
                .iter()
                .find(|(k, _)| field_key_matches(&field.key, k))
            {
                Some((_, v)) => {
                    path.push(PathSeg::Field(field.name.to_string()));
                    self.check_typeref(&field.ty, v, path);
                    self.check_constraints(&field.constraints, &field.ty, v, path);
                    path.pop();
                }
                None => {
                    if field.occurrence.is_required() {
                        self.err(path, format!("missing required field '{}'", field.name));
                    }
                }
            }
        }

        // Entries no named member takes are the map's other entries, when it
        // has a member with a computed key (dgtlrift/cddlc#82).
        let others: Vec<&(Value, Value)> = entries
            .iter()
            .filter(|(k, _)| !fields.iter().any(|f| field_key_matches(&f.key, k)))
            .collect();
        let Some(rest) = rest else {
            for (k, _) in others {
                self.err(path, format!("unknown field {}", describe_key(k)));
            }
            return;
        };
        if !s.more_rests.is_empty() {
            self.check_routed(s, &others, path);
            return;
        }
        check_cardinality(&rest.occurrence, others.len(), name, self, path);
        for (k, v) in others {
            path.push(PathSeg::Key(key_label(k)));
            if let Some(e) = self.try_check(&rest.key_ty, k, path).into_iter().next() {
                self.err(
                    path,
                    format!("unknown field {}: {}", describe_key(k), e.message),
                );
            } else {
                self.check_typeref(&rest.val_ty, v, path);
            }
            path.pop();
        }
    }

    /// A map's other entries when it has several members with computed keys
    /// (dgtlrift/cddlc#136): in the order they come, each goes to the first
    /// of them, in schema order, whose key type it matches and that has room
    /// for it; then each member must have its fewest entries.
    fn check_routed(
        &mut self,
        s: &cddlc_ir::StructDef,
        others: &[&(Value, Value)],
        path: &mut Vec<PathSeg>,
    ) {
        let rests: Vec<&cddlc_ir::MapRest> = s.rest.iter().chain(&s.more_rests).collect();
        let mut counts = vec![0u64; rests.len()];
        for (k, v) in others.iter().map(|e| (&e.0, &e.1)) {
            path.push(PathSeg::Key(key_label(k)));
            let to = rests.iter().enumerate().position(|(i, r)| {
                let (_, max) = cddlc_ir::member_bounds(&r.occurrence);
                max.is_none_or(|m| counts[i] < m)
                    && self.key_fits(&r.key_ty, k, path)
                    && key_meets(self.module, r, k)
            });
            match to {
                Some(i) => {
                    counts[i] += 1;
                    self.check_typeref(&rests[i].val_ty, v, path);
                }
                None => self.err(
                    path,
                    format!(
                        "unknown field {}: no member with a computed key takes it",
                        describe_key(k)
                    ),
                ),
            }
            path.pop();
        }
        for (r, n) in rests.iter().zip(counts) {
            let (min, _) = cddlc_ir::member_bounds(&r.occurrence);
            if n < min {
                self.err(
                    path,
                    format!(
                        "'{}' of '{}' needs at least {min} entr{}, found {n}",
                        r.name,
                        s.name,
                        if min == 1 { "y" } else { "ies" }
                    ),
                );
            }
        }
    }

    /// Whether a map key fits a computed key's type. A JSON object's keys are
    /// text, so there an integer key comes as its decimal text, as for named
    /// members (dgtlrift/cddlc#176).
    fn key_fits(&self, key_ty: &TypeRef, k: &Value, path: &[PathSeg]) -> bool {
        if self.try_check(key_ty, k, path).is_empty() {
            return true;
        }
        if self.require_tags {
            return false;
        }
        let Value::Text(t) = k else { return false };
        let n = if t.starts_with('-') {
            t.parse::<i64>().ok().map(Value::Int)
        } else {
            t.parse::<u64>().ok().map(Value::Uint)
        };
        n.filter(|n| key_label(n) == key_label(k))
            .is_some_and(|n| self.try_check(key_ty, &n, path).is_empty())
    }

    /// A record: a struct encoded as an array of its members' values, in order
    /// (RFC 8610 §3.4). Optional members come last and may be left off.
    fn check_record(
        &mut self,
        fields: &[FieldDef],
        name: &str,
        value: &Value,
        path: &mut Vec<PathSeg>,
    ) {
        let Value::Array(items) = value else {
            self.err(
                path,
                format!(
                    "expected an array for record '{name}', found {}",
                    kind_name(value)
                ),
            );
            return;
        };
        // A repeated member beside an optional or another repeated one: the
        // items are matched to members by type (dgtlrift/cddlc#134).
        if backtracks(fields) {
            self.check_record_matched(fields, name, items, path);
            return;
        }
        // One repeated member, every other one required: it holds the items
        // the others leave, inline (`[primary, * extension, payload]`;
        // dgtlrift/cddlc#134).
        if let Some(ri) = fields.iter().position(|f| f.occurrence.is_repeated()) {
            let fixed = fields.len() - 1;
            if items.len() < fixed {
                self.err(
                    path,
                    format!(
                        "record '{name}' needs at least {fixed} item(s), found {}",
                        items.len()
                    ),
                );
                return;
            }
            let reps = items.len() - fixed;
            let rf = &fields[ri];
            check_cardinality(
                &rf.occurrence,
                reps,
                &format!("{name}.{}", rf.name),
                self,
                path,
            );
            for (i, v) in items.iter().enumerate() {
                let field = if i < ri {
                    &fields[i]
                } else if i < ri + reps {
                    rf
                } else {
                    &fields[i - reps + 1]
                };
                path.push(PathSeg::Index(i));
                self.check_typeref(&field.ty, v, path);
                self.check_constraints(&field.constraints, &field.ty, v, path);
                path.pop();
            }
            return;
        }
        let required = fields.iter().filter(|f| f.occurrence.is_required()).count();
        if items.len() < required || items.len() > fields.len() {
            let want = if required == fields.len() {
                format!("{required}")
            } else {
                format!("{required} to {}", fields.len())
            };
            self.err(
                path,
                format!(
                    "record '{name}' needs {want} item(s), found {}",
                    items.len()
                ),
            );
            return;
        }
        // The array's length says which optional members it holds: the first
        // `len - required` of them (trailing ones, or COSE's one optional member
        // before required ones; dgtlrift/cddlc#134).
        let mut optional_left = items.len() - required;
        let present = fields.iter().filter(|f| {
            f.occurrence.is_required()
                || (optional_left > 0 && {
                    optional_left -= 1;
                    true
                })
        });
        for (i, (field, v)) in present.zip(items).enumerate() {
            path.push(PathSeg::Index(i));
            self.check_typeref(&field.ty, v, path);
            self.check_constraints(&field.constraints, &field.ty, v, path);
            path.pop();
        }
    }

    /// A record whose items are matched to its members by type, as CDDL
    /// matches a group: in order, greedily, with backtracking
    /// (`cddlc_ir::match_record`). An item fits a member when it's of the
    /// member's type and meets its controls.
    fn check_record_matched(
        &mut self,
        fields: &[FieldDef],
        name: &str,
        items: &[Value],
        path: &mut Vec<PathSeg>,
    ) {
        let bounds: Vec<_> = fields
            .iter()
            .map(|f| cddlc_ir::member_bounds(&f.occurrence))
            .collect();
        let matched = {
            let this = &*self;
            let base: &[PathSeg] = path;
            cddlc_ir::match_record(&bounds, items.len() as u64, &mut |m, i| {
                let f = &fields[m];
                let mut p = base.to_vec();
                p.push(PathSeg::Index(i as usize));
                let mut sub = Ctx {
                    module: this.module,
                    errors: Vec::new(),
                    depth: this.depth,
                    require_tags: this.require_tags,
                };
                let v = &items[i as usize];
                sub.check_typeref(&f.ty, v, &mut p);
                sub.check_constraints(&f.constraints, &f.ty, v, &mut p);
                sub.errors.is_empty()
            })
        };
        let counts = match matched {
            Ok(counts) => counts,
            Err(at) if at as usize >= items.len() => {
                let need: u64 = bounds.iter().map(|b| b.0).sum();
                self.err(
                    path,
                    format!(
                        "record '{name}' needs at least {need} item(s), found {}",
                        items.len()
                    ),
                );
                return;
            }
            Err(at) => {
                path.push(PathSeg::Index(at as usize));
                self.err(
                    path,
                    format!("item {at} of record '{name}' matches none of the members it could be"),
                );
                path.pop();
                return;
            }
        };
        let mut i = 0usize;
        for (f, k) in fields.iter().zip(counts) {
            for _ in 0..k {
                path.push(PathSeg::Index(i));
                self.check_typeref(&f.ty, &items[i], path);
                self.check_constraints(&f.constraints, &f.ty, &items[i], path);
                path.pop();
                i += 1;
            }
        }
    }

    fn check_enum(
        &mut self,
        variants: &[cddlc_ir::EnumVariant],
        name: &str,
        value: &Value,
        path: &mut Vec<PathSeg>,
    ) {
        let mut attempts: Vec<(String, Vec<ValidationError>)> = Vec::new();
        for variant in variants {
            let errs = self.try_check_variant(variant, value, path);
            if errs.is_empty() {
                return;
            }
            attempts.push((variant.name.to_string(), errs));
        }
        let mut msg = format!("value matched no variant of '{name}'");
        for (vname, errs) in &attempts {
            if let Some(first) = errs.first() {
                msg.push_str(&format!(" [{vname}: {}]", first.message));
            }
        }
        self.err(path, msg);
    }

    fn check_array(
        &mut self,
        element: &TypeRef,
        occurrence: &Occurrence,
        name: &str,
        value: &Value,
        path: &mut Vec<PathSeg>,
    ) {
        let Value::Array(items) = value else {
            self.err(
                path,
                format!("expected an array for '{name}', found {}", kind_name(value)),
            );
            return;
        };
        check_cardinality(occurrence, items.len(), name, self, path);
        for (i, item) in items.iter().enumerate() {
            path.push(PathSeg::Index(i));
            self.check_typeref(element, item, path);
            path.pop();
        }
    }

    /// An array of a repeated group (`[* (a: uint, b: tstr)]`): each run of
    /// the group's members, in turn, is one record (dgtlrift/cddlc#90).
    fn check_flat_array(&mut self, a: &cddlc_ir::ArrayDef, value: &Value, path: &mut Vec<PathSeg>) {
        let Value::Array(items) = value else {
            self.err(
                path,
                format!(
                    "expected an array for '{}', found {}",
                    a.name,
                    kind_name(value)
                ),
            );
            return;
        };
        let module = self.module;
        let Some(TypeDef::Struct(rec)) = (match &a.element {
            TypeRef::Named(n) => module.get(n),
            _ => None,
        }) else {
            self.err(path, format!("'{}' names no record for its group", a.name));
            return;
        };
        let width = rec.fields.len().max(1);
        if items.len() % width != 0 {
            self.err(
                path,
                format!(
                    "'{}' repeats a group of {width} items, but holds {} item(s)",
                    a.name,
                    items.len()
                ),
            );
            return;
        }
        check_cardinality(&a.occurrence, items.len() / width, &a.name, self, path);
        for (i, chunk) in items.chunks(width).enumerate() {
            for (j, (field, v)) in rec.fields.iter().zip(chunk).enumerate() {
                path.push(PathSeg::Index(i * width + j));
                self.check_typeref(&field.ty, v, path);
                self.check_constraints(&field.constraints, &field.ty, v, path);
                path.pop();
            }
        }
    }

    /// A table (`{ * K => V }`): every entry's key is a `K` and value a `V`,
    /// and the number of entries fits the occurrence (dgtlrift/cddlc#82).
    fn check_map(&mut self, m: &cddlc_ir::MapDef, value: &Value, path: &mut Vec<PathSeg>) {
        let Value::Map(entries) = value else {
            self.err(
                path,
                format!(
                    "expected a map for '{}', found {}",
                    m.name,
                    kind_name(value)
                ),
            );
            return;
        };
        match m.occurrence {
            // `{ tstr => uint }` has exactly one entry; `?` at most one.
            Occurrence::Required if entries.len() != 1 => {
                self.err(
                    path,
                    format!(
                        "'{}' requires exactly 1 entry, found {}",
                        m.name,
                        entries.len()
                    ),
                );
            }
            Occurrence::Optional if entries.len() > 1 => {
                self.err(
                    path,
                    format!(
                        "'{}' allows at most 1 entry, found {}",
                        m.name,
                        entries.len()
                    ),
                );
            }
            ref occ => check_cardinality(occ, entries.len(), &m.name, self, path),
        }
        for (k, v) in entries {
            path.push(PathSeg::Key(key_label(k)));
            let key_errs = self.try_check(&m.key_ty, k, path);
            if let Some(e) = key_errs.into_iter().next() {
                self.err(path, format!("invalid key: {}", e.message));
            }
            self.check_typeref(&m.val_ty, v, path);
            path.pop();
        }
    }

    // ── Type references ──────────────────────────────────────────────────

    fn check_typeref(&mut self, tr: &TypeRef, value: &Value, path: &mut Vec<PathSeg>) {
        match tr {
            TypeRef::Primitive(p) => self.check_primitive(p, value, path),
            TypeRef::Named(name) => match self.module.get(name) {
                Some(def) => self.check_def(def, value, path),
                None => self.err(
                    path,
                    format!("internal error: type '{name}' is referenced but not defined"),
                ),
            },
            TypeRef::Choice(variants) => {
                let mut attempts: Vec<Vec<ValidationError>> = Vec::new();
                for v in variants {
                    let errs = self.try_check(v, value, path);
                    if errs.is_empty() {
                        return;
                    }
                    attempts.push(errs);
                }
                let detail = attempts
                    .iter()
                    .filter_map(|e| e.first())
                    .map(|e| e.message.as_str())
                    .collect::<Vec<_>>()
                    .join(" | ");
                self.err(
                    path,
                    format!("value did not match any alternative: {detail}"),
                );
            }
            // A bignum (`biguint = #6.2(bstr)`, `bignint = #6.3(bstr)`): the CBOR
            // decoder reads one that fits as a plain integer, dropping the tag.
            TypeRef::Tagged(tag, inner)
                if matches!(
                    (tag.0, inner.as_ref(), value),
                    (2, TypeRef::Primitive(Primitive::Bstr), Value::Uint(_))
                        | (3, TypeRef::Primitive(Primitive::Bstr), Value::Int(_))
                ) => {}
            TypeRef::Tagged(tag, inner) => {
                if let Some(payload) = self.unwrap_tag(Some(*tag), value, path) {
                    self.check_typeref(inner, payload, path);
                }
            }
        }
    }

    fn check_primitive(&mut self, p: &Primitive, value: &Value, path: &mut Vec<PathSeg>) {
        let ok = match (p, value) {
            (Primitive::Any, _) => true,
            (Primitive::Bool, Value::Bool(_)) => true,
            (Primitive::Null, Value::Null) => true,
            (Primitive::Undefined, Value::Undefined) => true,
            // JSON has no undefined; its null stands in.
            (Primitive::Undefined, Value::Null) => !self.require_tags,
            // A CBOR float is the width it was encoded at (RFC 8610 Appendix D:
            // `float16 = #7.25`, ...); `float` is any of them.
            (Primitive::Float16, Value::SizedFloat(_, w)) => *w == 16,
            (Primitive::Float32, Value::SizedFloat(_, w)) => *w == 32,
            (Primitive::Float64, Value::SizedFloat(_, w)) => *w == 64,
            (Primitive::Float, Value::SizedFloat(..)) => true,
            (Primitive::Uint, Value::Uint(_)) => true,
            (Primitive::Int, Value::Uint(_) | Value::Int(_)) => true,
            // A float of no known width (JSON, or diagnostic notation without
            // an encoding indicator) is any float.
            (
                Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float,
                Value::Float(_),
            ) => true,
            // JSON has one number type: an integer can stand for a float. In
            // CBOR an integer is its own major type (dgtlrift/cddlc#114).
            (
                Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float,
                Value::Uint(_) | Value::Int(_),
            ) => !self.require_tags,
            (Primitive::Tstr, Value::Text(_)) => true,
            (Primitive::Bstr, Value::Bytes(_)) => true,
            // JSON has no byte strings: base64url text stands for one. CBOR
            // does, so there a text string is never a `bstr`.
            (Primitive::Bstr, Value::Text(s)) => {
                !self.require_tags && decode_base64url(s).is_some()
            }
            _ => false,
        };
        if !ok {
            self.err(
                path,
                format!("expected {}, found {}", primitive_name(p), kind_name(value)),
            );
        }
    }

    fn unwrap_tag<'v>(
        &mut self,
        tagged: Option<CborTag>,
        value: &'v Value,
        path: &mut Vec<PathSeg>,
    ) -> Option<&'v Value> {
        let Some(tag) = tagged else {
            return Some(value);
        };
        match value {
            Value::Tag(n, inner) if *n == tag.0 => Some(inner.as_ref()),
            Value::Tag(n, _) => {
                self.err(path, format!("expected CBOR tag {}, found tag {n}", tag.0));
                None
            }
            // CBOR: the tag is part of the type (RFC 8610 §3.6).
            _ if self.require_tags => {
                self.err(
                    path,
                    format!(
                        "expected CBOR tag {}, found an untagged {}",
                        tag.0,
                        kind_name(value)
                    ),
                );
                None
            }
            // JSON has no tags: validate the payload directly. See lib.rs docs.
            _ => Some(value),
        }
    }

    // ── Resolve a TypeRef down to its ultimate Primitive, when unambiguous ─
    // Used only to disambiguate how `.size` should measure a `Value::Text`
    // (decoded base64url bytes for a `bstr` field vs. UTF-8 length for `tstr`).

    fn base_primitive(&self, tr: &TypeRef, depth: usize) -> Option<Primitive> {
        if depth > MAX_DEPTH {
            return None;
        }
        match tr {
            TypeRef::Primitive(p) => Some(p.clone()),
            TypeRef::Named(name) => match self.module.get(name) {
                Some(TypeDef::Alias(a)) => self.base_primitive(&a.ty, depth + 1),
                _ => None,
            },
            TypeRef::Tagged(_, inner) => self.base_primitive(inner, depth + 1),
            TypeRef::Choice(_) => None,
        }
    }

    // ── Constraints ──────────────────────────────────────────────────────

    fn check_constraints(
        &mut self,
        constraints: &[Constraint],
        base_ty: &TypeRef,
        value: &Value,
        path: &mut Vec<PathSeg>,
    ) {
        if constraints.is_empty() {
            return;
        }
        let prim = self.base_primitive(base_ty, 0);
        for c in constraints {
            match c {
                Constraint::SizeExact(n) => self.check_size(&prim, value, Some(*n), Some(*n), path),
                Constraint::SizeRange { min, max } => {
                    self.check_size(&prim, value, *min, *max, path)
                }
                Constraint::ValueRangeInt {
                    min,
                    max,
                    inclusive,
                } => self.check_range(
                    value,
                    min.map(|n| n as i128),
                    max.map(|n| n as i128),
                    *inclusive,
                    path,
                ),
                Constraint::ValueRangeUint {
                    min,
                    max,
                    inclusive,
                } => self.check_range(
                    value,
                    min.map(|n| n as i128),
                    max.map(|n| n as i128),
                    *inclusive,
                    path,
                ),
                Constraint::ValueRangeF64 {
                    min,
                    max,
                    min_inclusive,
                    max_inclusive,
                } => self.check_range_f64(value, *min, *max, *min_inclusive, *max_inclusive, path),
                Constraint::Eq(lit) => {
                    if !literal_eq(lit, value) {
                        self.err(
                            path,
                            format!(
                                "expected value equal to {}, found {}",
                                describe_literal(lit),
                                kind_name(value)
                            ),
                        );
                    }
                }
                Constraint::Ne(lit) => {
                    if literal_eq(lit, value) {
                        self.err(
                            path,
                            format!("value must not equal {}", describe_literal(lit)),
                        );
                    }
                }
                // The regular expression `.abnf` lowers to as well, for generated
                // code: the grammar itself is checked below.
                Constraint::Regexp { pattern, .. } if from_abnf(constraints, pattern) => {}
                Constraint::Regexp { pattern, .. } => self.check_regexp(value, pattern, path),
                Constraint::Abnf { grammar, bytes } => {
                    self.check_abnf(value, grammar, *bytes, path)
                }
                Constraint::CborEmbedded(inner) => {
                    self.check_cbor_embedded(value, inner, false, path)
                }
                Constraint::CborSeq(inner) => self.check_cbor_embedded(value, inner, true, path),
                // Informational only — does not relax presence/type checks.
                Constraint::Default(_) => {}
                Constraint::Bits(bits) => self.check_bits(value, bits, path),
                Constraint::TextEncoded {
                    encoding,
                    ty,
                    constraints,
                } => self.check_text_encoded(value, *encoding, ty, constraints, path),
                Constraint::TagNumbers {
                    numbers,
                    ty,
                    constraints,
                } => self.check_tag_numbers(value, numbers, ty, constraints, path),
            }
        }
    }

    /// `.abnf` / `.abnfb` (RFC 9165 §3): text or bytes that are the grammar's
    /// start element, as code points (`.abnf`) or bytes (`.abnfb`).
    fn check_abnf(&mut self, value: &Value, grammar: &str, bytes: bool, path: &mut Vec<PathSeg>) {
        let op = if bytes { ".abnfb" } else { ".abnf" };
        let input: Vec<u32> = match (value, bytes) {
            (Value::Text(t), false) => t.chars().map(|c| c as u32).collect(),
            (Value::Text(t), true) => t.bytes().map(u32::from).collect(),
            (Value::Bytes(b), true) => b.iter().copied().map(u32::from).collect(),
            (Value::Bytes(b), false) => match std::str::from_utf8(b) {
                Ok(t) => t.chars().map(|c| c as u32).collect(),
                Err(_) => {
                    self.err(path, format!("{op}: the bytes aren't UTF-8 text"));
                    return;
                }
            },
            _ => {
                self.err(
                    path,
                    format!("{op} applies to a string, found {}", kind_name(value)),
                );
                return;
            }
        };
        match abnf_grammar(grammar) {
            Ok(g) if g.matches(&input) => {}
            Ok(_) => {
                let first = grammar
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                self.err(
                    path,
                    format!("value doesn't match the {op} grammar ({first})"),
                );
            }
            Err(e) => self.err(path, format!("schema error: invalid {op} grammar: {e}")),
        }
    }

    /// A tag whose number is a type (RFC 9682 §3.2): its number in `numbers`,
    /// its content `ty` with `constraints`.
    fn check_tag_numbers(
        &mut self,
        value: &Value,
        numbers: &[(u64, u64)],
        ty: &TypeRef,
        constraints: &[Constraint],
        path: &mut Vec<PathSeg>,
    ) {
        let Value::Tag(n, inner) = value else {
            // JSON has no tags: its value is the content.
            if self.require_tags {
                self.err(
                    path,
                    format!("expected a CBOR tag, found {}", kind_name(value)),
                );
            } else {
                self.check_typeref(ty, value, path);
                self.check_constraints(constraints, ty, value, path);
            }
            return;
        };
        if !numbers.iter().any(|(lo, hi)| (lo..=hi).contains(&n)) {
            let want: Vec<String> = numbers
                .iter()
                .map(|(lo, hi)| {
                    if lo == hi {
                        lo.to_string()
                    } else {
                        format!("{lo}..{hi}")
                    }
                })
                .collect();
            self.err(
                path,
                format!(
                    "expected a CBOR tag numbered {}, found tag {n}",
                    want.join(" or ")
                ),
            );
            return;
        }
        self.check_typeref(ty, inner, path);
        self.check_constraints(constraints, ty, inner, path);
    }

    /// RFC 9741: text holding bytes, an integer or JSON, which must match `ty`.
    fn check_text_encoded(
        &mut self,
        value: &Value,
        encoding: TextEncoding,
        ty: &TypeRef,
        constraints: &[Constraint],
        path: &mut Vec<PathSeg>,
    ) {
        let op = encoding.control();
        let Value::Text(t) = value else {
            self.err(
                path,
                format!("{op} applies to text, found {}", kind_name(value)),
            );
            return;
        };
        let inner = match crate::text_encoding::decode(encoding, t) {
            Ok(v) => v,
            Err(why) => {
                self.err(path, format!("{op}: {why}"));
                return;
            }
        };
        self.check_typeref(ty, &inner, path);
        self.check_constraints(constraints, ty, &inner, path);
    }

    /// `.bits`: only the listed bit numbers are set (RFC 8610 §3.8.2).
    fn check_bits(&mut self, value: &Value, bits: &[u64], path: &mut Vec<PathSeg>) {
        let set: Vec<u64> = match value {
            Value::Uint(n) => (0..64).filter(|i| n >> i & 1 == 1).collect(),
            Value::Bytes(b) => b
                .iter()
                .enumerate()
                .flat_map(|(i, byte)| {
                    (0..8)
                        .filter(move |j| byte >> j & 1 == 1)
                        .map(move |j| i as u64 * 8 + j)
                })
                .collect(),
            // JSON has no byte strings: they are base64url text.
            Value::Text(t) => match decode_base64url(t) {
                Some(b) => return self.check_bits(&Value::Bytes(b), bits, path),
                None => {
                    self.err(
                        path,
                        "expected an unsigned integer or byte string for .bits".to_string(),
                    );
                    return;
                }
            },
            other => {
                self.err(
                    path,
                    format!(
                        "expected an unsigned integer or byte string for .bits, found {}",
                        kind_name(other)
                    ),
                );
                return;
            }
        };
        if let Some(b) = set.iter().find(|b| !bits.contains(b)) {
            self.err(
                path,
                format!("bit {b} is set, but .bits allows only {bits:?}"),
            );
        }
    }

    fn check_size(
        &mut self,
        prim: &Option<Primitive>,
        value: &Value,
        min: Option<usize>,
        max: Option<usize>,
        path: &mut Vec<PathSeg>,
    ) {
        // `.size` on an integer bounds its byte-width representation, not a
        // container length (RFC 8610 §3.8.1), matching the semantics
        // `backend-c`'s codegen already assumes for numeric `.size`.
        if matches!(prim, Some(Primitive::Uint) | Some(Primitive::Int)) {
            let n: Option<i128> = match value {
                Value::Uint(u) => Some(*u as i128),
                Value::Int(i) => Some(*i as i128),
                _ => None,
            };
            let Some(n) = n else {
                self.err(
                    path,
                    format!("expected an integer, found {}", kind_name(value)),
                );
                return;
            };
            if let Some(bytes) = max {
                let bits = (bytes as u32) * 8;
                let (lo, hi) = if matches!(prim, Some(Primitive::Uint)) {
                    (0i128, (1i128 << bits) - 1)
                } else {
                    (
                        -(1i128 << (bits.saturating_sub(1))),
                        (1i128 << bits.saturating_sub(1)) - 1,
                    )
                };
                if n < lo || n > hi {
                    self.err(path, format!("value {n} does not fit in {bytes} byte(s)"));
                }
            }
            return;
        }

        let len = match value {
            Value::Bytes(b) => b.len(),
            Value::Text(s) => match prim {
                Some(Primitive::Bstr) => decode_base64url(s).map(|b| b.len()).unwrap_or(s.len()),
                _ => s.len(),
            },
            Value::Array(a) => a.len(),
            _ => {
                self.err(
                    path,
                    format!(".size constraint does not apply to {}", kind_name(value)),
                );
                return;
            }
        };
        if let Some(min) = min {
            if len < min {
                self.err(path, format!(".size: expected at least {min}, found {len}"));
                return;
            }
        }
        if let Some(max) = max {
            if len > max {
                self.err(path, format!(".size: expected at most {max}, found {len}"));
            }
        }
    }

    fn check_range(
        &mut self,
        value: &Value,
        min: Option<i128>,
        max: Option<i128>,
        inclusive: bool,
        path: &mut Vec<PathSeg>,
    ) {
        let n: Option<i128> = match value {
            Value::Uint(u) => Some(*u as i128),
            Value::Int(i) => Some(*i as i128),
            Value::Float(f) | Value::SizedFloat(f, _) => Some(*f as i128),
            _ => None,
        };
        let Some(n) = n else {
            self.err(
                path,
                format!("expected a number, found {}", kind_name(value)),
            );
            return;
        };
        // The lower bound of a CDDL range (`lo..hi` / `lo...hi`) is always
        // inclusive per RFC 8610 — only the upper bound's inclusivity varies.
        if let Some(min) = min {
            if n < min {
                self.err(path, format!("value {n} is below the minimum {min}"));
                return;
            }
        }
        if let Some(max) = max {
            let over = if inclusive { n > max } else { n >= max };
            if over {
                self.err(path, format!("value {n} is above the maximum {max}"));
            }
        }
    }

    fn check_range_f64(
        &mut self,
        value: &Value,
        min: Option<f64>,
        max: Option<f64>,
        min_inclusive: bool,
        max_inclusive: bool,
        path: &mut Vec<PathSeg>,
    ) {
        let n: Option<f64> = match value {
            Value::Uint(u) => Some(*u as f64),
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) | Value::SizedFloat(f, _) => Some(*f),
            _ => None,
        };
        let Some(n) = n else {
            self.err(
                path,
                format!("expected a number, found {}", kind_name(value)),
            );
            return;
        };
        if let Some(min) = min {
            // `.gt` excludes its minimum (dgtlrift/cddlc#360).
            if min_inclusive && n < min {
                self.err(path, format!("value {n} is below the minimum {min}"));
                return;
            }
            if !min_inclusive && n <= min {
                self.err(path, format!("value {n} must be greater than {min}"));
                return;
            }
        }
        if let Some(max) = max {
            if max_inclusive && n > max {
                self.err(path, format!("value {n} is above the maximum {max}"));
            }
            if !max_inclusive && n >= max {
                self.err(path, format!("value {n} must be less than {max}"));
            }
        }
    }

    fn check_regexp(&mut self, value: &Value, pattern: &str, path: &mut Vec<PathSeg>) {
        let Value::Text(s) = value else {
            self.err(
                path,
                format!(".regexp constraint does not apply to {}", kind_name(value)),
            );
            return;
        };
        // XSD regular expressions match the whole text (RFC 8610 §3.8.3), as
        // the generated code does: `[a-z]+` doesn't accept "a1b"
        // (dgtlrift/cddlc#257).
        let re = match crate::regexp_text::whole(pattern) {
            Ok(re) => re,
            Err(e) => {
                self.err(
                    path,
                    format!("schema error: invalid .regexp pattern '{pattern}': {e}"),
                );
                return;
            }
        };
        if !re.is_match(s) {
            self.err(path, format!("'{s}' does not match pattern /{pattern}/"));
        }
    }

    fn check_cbor_embedded(
        &mut self,
        value: &Value,
        inner: &TypeRef,
        is_seq: bool,
        path: &mut Vec<PathSeg>,
    ) {
        let bytes: Vec<u8> = match value {
            Value::Bytes(b) => b.clone(),
            Value::Text(s) => match decode_base64url(s) {
                Some(b) => b,
                None => {
                    self.err(
                        path,
                        "expected base64url-encoded bytes for embedded CBOR".to_owned(),
                    );
                    return;
                }
            },
            _ => {
                self.err(
                    path,
                    format!(
                        ".cbor/.cborseq constraint does not apply to {}",
                        kind_name(value)
                    ),
                );
                return;
            }
        };

        if !is_seq {
            match crate::cbor::decode(&bytes) {
                Ok(v) => self.check_typeref(inner, &v, path),
                Err(e) => self.err(path, format!("embedded CBOR did not decode: {e}")),
            }
            return;
        }
        match crate::cbor::decode_seq(&bytes) {
            Ok(items) => {
                for (i, v) in items.iter().enumerate() {
                    path.push(PathSeg::Index(i));
                    self.check_typeref(inner, v, path);
                    path.pop();
                }
            }
            Err(e) => self.err(path, format!("embedded CBOR sequence did not decode: {e}")),
        }
    }
}

fn check_cardinality(
    occ: &Occurrence,
    len: usize,
    name: &str,
    ctx: &mut Ctx,
    path: &mut Vec<PathSeg>,
) {
    match occ {
        Occurrence::Required | Occurrence::Optional | Occurrence::ZeroOrMore { .. } => {}
        Occurrence::OneOrMore { .. } => {
            if len < 1 {
                ctx.err(
                    path,
                    format!("'{name}' requires at least 1 element, found 0"),
                );
            }
        }
        Occurrence::Bounded { min, max, .. } => {
            if (len as u32) < *min {
                ctx.err(
                    path,
                    format!("'{name}' requires at least {min} element(s), found {len}"),
                );
            } else if let Some(max) = max {
                if (len as u32) > *max {
                    ctx.err(
                        path,
                        format!("'{name}' allows at most {max} element(s), found {len}"),
                    );
                }
            }
        }
    }
}

fn field_key_matches(field_key: &FieldKey, entry_key: &Value) -> bool {
    match (field_key, entry_key) {
        (FieldKey::Text(name), Value::Text(k)) => name.as_str() == k.as_str(),
        (FieldKey::Int(n), Value::Int(k)) => n == k,
        (FieldKey::Int(n), Value::Uint(k)) => *n >= 0 && (*n as u64) == *k,
        (FieldKey::Uint(n), Value::Uint(k)) => n == k,
        (FieldKey::Uint(n), Value::Int(k)) => *k >= 0 && (*k as u64) == *n,
        // A JSON object's keys are text: an integer key as its decimal text
        // (dgtlrift/cddlc#176).
        (FieldKey::Int(n), Value::Text(k)) => k.as_str() == n.to_string(),
        (FieldKey::Uint(n), Value::Text(k)) => k.as_str() == n.to_string(),
        _ => false,
    }
}

fn literal_eq(lit: &LiteralValue, value: &Value) -> bool {
    match (lit, value) {
        (LiteralValue::Bool(a), Value::Bool(b)) => a == b,
        (LiteralValue::Null, Value::Null) => true,
        (LiteralValue::Uint(a), Value::Uint(b)) => a == b,
        (LiteralValue::Uint(a), Value::Int(b)) => *b >= 0 && (*b as u64) == *a,
        (LiteralValue::Int(a), Value::Int(b)) => a == b,
        (LiteralValue::Int(a), Value::Uint(b)) => *a >= 0 && (*a as u64) == *b,
        (LiteralValue::Float(a), Value::Float(b) | Value::SizedFloat(b, _)) => a == b,
        (LiteralValue::Text(a), Value::Text(b)) => a == b,
        (LiteralValue::Bytes(a), Value::Bytes(b)) => a == b,
        (LiteralValue::Bytes(a), Value::Text(b)) => decode_base64url(b).is_some_and(|d| &d == a),
        _ => false,
    }
}

fn decode_base64url(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .ok()
}

/// A map key as shown in an error path (`{x}`, `{3}`).
fn key_label(v: &Value) -> String {
    match v {
        Value::Text(s) => s.clone(),
        Value::Uint(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        other => kind_name(other).to_owned(),
    }
}

fn describe_key(v: &Value) -> String {
    match v {
        Value::Text(s) => format!("'{s}'"),
        other => kind_name(other).to_owned(),
    }
}

fn describe_literal(lit: &LiteralValue) -> String {
    match lit {
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Null => "null".to_owned(),
        LiteralValue::Uint(n) => n.to_string(),
        LiteralValue::Int(n) => n.to_string(),
        LiteralValue::Float(f) => f.to_string(),
        LiteralValue::Bytes(_) => "<bytes>".to_owned(),
        LiteralValue::Text(s) => format!("'{s}'"),
    }
}

fn kind_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Uint(_) => "uint",
        Value::Int(_) => "int",
        Value::Float(_) => "float",
        Value::SizedFloat(_, 16) => "float16",
        Value::SizedFloat(_, 32) => "float32",
        Value::SizedFloat(..) => "float64",
        Value::Undefined => "undefined",
        Value::Simple(_) => "simple value",
        Value::Text(_) => "text",
        Value::Bytes(_) => "bytes",
        Value::Array(_) => "array",
        Value::Map(_) => "map",
        Value::Tag(..) => "tagged value",
    }
}

fn primitive_name(p: &Primitive) -> &'static str {
    match p {
        Primitive::Bool => "bool",
        Primitive::Null => "null",
        Primitive::Undefined => "undefined",
        Primitive::Uint => "uint",
        Primitive::Int => "int",
        Primitive::Float16 => "float16",
        Primitive::Float32 => "float32",
        Primitive::Float64 => "float64",
        Primitive::Float => "float",
        Primitive::Bstr => "bstr",
        Primitive::Tstr => "tstr",
        Primitive::Any => "any",
    }
}

/// Whether `pattern` is the regular expression an `.abnf` among `constraints`
/// lowered to.
fn from_abnf(constraints: &[Constraint], pattern: &str) -> bool {
    constraints.iter().any(|c| match c {
        Constraint::Abnf { grammar, .. } => abnf_grammar(grammar)
            .ok()
            .and_then(|g| g.to_regexp())
            .is_some_and(|re| re == pattern),
        _ => false,
    })
}

thread_local! {
    /// Each `.abnf` grammar, parsed once.
    static GRAMMARS: std::cell::RefCell<std::collections::HashMap<String, Result<std::rc::Rc<cddlc_ir::abnf::Grammar>, String>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn abnf_grammar(src: &str) -> Result<std::rc::Rc<cddlc_ir::abnf::Grammar>, String> {
    GRAMMARS.with(|g| {
        g.borrow_mut()
            .entry(src.to_owned())
            .or_insert_with(|| cddlc_ir::abnf::Grammar::parse(src).map(std::rc::Rc::new))
            .clone()
    })
}

/// Whether a record's items are matched to its members by type: it repeats a
/// member beside an optional or another repeated one (dgtlrift/cddlc#134).
fn backtracks(fields: &[FieldDef]) -> bool {
    let repeated = fields.iter().filter(|f| f.occurrence.is_repeated()).count();
    let optional = fields
        .iter()
        .filter(|f| matches!(f.occurrence, Occurrence::Optional))
        .count();
    repeated > 1 || (repeated == 1 && optional > 0)
}
