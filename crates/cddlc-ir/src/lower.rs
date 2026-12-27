/// AST → IR lowering.
///
/// Walks the parser [`CddlModule`] and produces a resolved [`IrModule`].
///
/// Stages (in order):
/// 1. Collect all rule names into a resolution table (forward-decl pass)
/// 2. Collect generic rule templates
/// 3. Lower each non-generic rule:
///    a. Resolve type references (prelude, user rules, generics)
///    b. Lower control operators → Constraints
///    c. Propagate pragma metadata (capacity, doc, deprecated, regex-hook)
///    d. Classify each rule as Struct / Enum / Array / Map / Alias
/// 4. Topological sort
/// 5. Emit LowerResult
use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use smol_str::SmolStr;

use cddlc_parser::{
    CddlModule, GroupChoice, MemberKind, Occurrence as AstOcc, Pragma, PragmaValue, Rule, RuleKind,
    Spanned, Type, Type1, Type2, Value,
};

use crate::error::{IrError, IrWarning, LowerResult};
use crate::lower_constraints::{lower_type_op, lower_value};
use crate::prelude::is_prelude;
use crate::types::{
    AliasDef, ArrayDef, Capacity, CborTag, Constraint, EnumDef, EnumVariant, FieldDef, FieldKey,
    IrModule, LiteralValue, MapDef, MapRest, Occurrence, Primitive, Sources, StructDef,
    StructEncoding, TextEncoding, TypeDef, TypeRef,
};

// ── Public entry point ────────────────────────────────────────────────────────

/// Lower a parsed [`CddlModule`] into a resolved [`IrModule`].
///
/// `default_capacity` and `default_str_capacity` come from CLI flags;
/// they are used when a rule has no `@capacity`/`@str-capacity` pragma.
pub fn lower(
    module: &CddlModule,
    default_capacity: usize,
    default_str_capacity: usize,
) -> Result<LowerResult, IrError> {
    if module.rules.is_empty() {
        return Err(IrError::NoRules {
            path: module.source_path.display().to_string(),
        });
    }
    let mut ctx = LowerCtx::new(module, default_capacity, default_str_capacity);
    ctx.run()
}

// ── Lowering context ──────────────────────────────────────────────────────────

struct LowerCtx<'m> {
    module: &'m CddlModule,
    default_capacity: usize,
    _default_str_capacity: usize,

    /// All rule names defined in this module (for forward-ref resolution).
    known_rules: HashSet<SmolStr>,

    /// Generic rule templates: name → (params, rule).
    generics: HashMap<SmolStr, (Vec<SmolStr>, &'m Rule)>,

    /// Output accumulator — in definition order (topo sort applied later).
    output: IndexMap<SmolStr, TypeDef>,

    /// Where each type and field was written (dgtlrift/cddlc#9).
    sources: Sources,

    /// The generic parameters whose argument is a literal (`g<1>`), while
    /// that instance is lowered: substituted as the literal.
    literal_args: HashMap<SmolStr, Value>,
    warnings: Vec<IrWarning>,

    /// The type an inline map or array of just a group rule (`{ g }`, `[ g ]`)
    /// was lowered to, keyed by (is it an array, the group's name): one type
    /// for every use, which also ends a group that recurses through one
    /// (`schema = ( elements: { schema } // ... )`, RFC 8927).
    inline_groups: HashMap<(bool, SmolStr), SmolStr>,

    /// A map rule `{ ... } .and other`: the rule, and the map whose members
    /// it also has, merged in once every rule is lowered (WebDriver BiDi's
    /// `script.DateRemoteValue`, dgtlrift/cddlc#157).
    and_merges: Vec<(SmolStr, SmolStr)>,
}

impl<'m> LowerCtx<'m> {
    fn new(module: &'m CddlModule, default_capacity: usize, default_str_capacity: usize) -> Self {
        Self {
            module,
            default_capacity,
            _default_str_capacity: default_str_capacity,
            known_rules: HashSet::new(),
            generics: HashMap::new(),
            output: IndexMap::new(),
            sources: Sources::default(),
            literal_args: HashMap::new(),
            warnings: Vec::new(),
            inline_groups: HashMap::new(),
            and_merges: Vec::new(),
        }
    }

    fn run(&mut self) -> Result<LowerResult, IrError> {
        // Pass 1: collect all defined names
        for sr in &self.module.rules {
            self.known_rules.insert(sr.node.name.node.0.clone());
        }

        // Pass 2: collect generic templates
        for sr in &self.module.rules {
            let rule = &sr.node;
            if !rule.generic_params.is_empty() {
                let params: Vec<SmolStr> = rule
                    .generic_params
                    .iter()
                    .map(|p| p.node.0.clone())
                    .collect();
                self.generics
                    .insert(rule.name.node.0.clone(), (params, rule));
            }
        }

        // Pass 3: lower non-generic rules
        for sr in &self.module.rules {
            let rule = &sr.node;
            if rule.generic_params.is_empty() {
                self.lower_rule(rule)?;
            }
        }

        // An integer label named after its rule keeps its number's name when
        // that rule's name is another member's too (`{ name: tstr, ? name => int }`
        // with `name = 0`), so no struct has two members of one name.
        self.unclash_label_names();

        // The keys of a map's other entries are text, integers, or a choice of
        // them (COSE's `* label => values` with `label = int / tstr`,
        // dgtlrift/cddlc#136); checked once every alias is lowered.
        for def in self.output.values() {
            if let TypeDef::Struct(st) = def {
                for rest in st.rest.iter().chain(&st.more_rests) {
                    if !self.is_scalar_key(&rest.key_ty, 0) {
                        return Err(IrError::Unsupported {
                            rule: st.name.to_string(),
                            reason:
                                "a computed key other than text or integers alongside named members"
                                    .into(),
                        });
                    }
                }
            }
        }
        // `{ ... } .and other`: the other map's members, after the rule's own.
        for (target, other) in std::mem::take(&mut self.and_merges) {
            let mut src = other.clone();
            for _ in 0..8 {
                match self.output.get(&src) {
                    Some(TypeDef::Alias(a)) => match &a.ty {
                        TypeRef::Named(n) => src = n.clone(),
                        _ => break,
                    },
                    _ => break,
                }
            }
            let Some(TypeDef::Struct(from)) = self.output.get(&src) else {
                continue;
            };
            if from.encoding != StructEncoding::Map {
                continue;
            }
            let extra = from.fields.clone();
            if let Some(TypeDef::Struct(to)) = self.output.get_mut(&target) {
                for f in extra {
                    if !to.fields.iter().any(|g| g.key == f.key) {
                        to.fields.push(f);
                    }
                }
            }
        }
        // A choice of maps tries the more specific first: one that pins more
        // members to a literal (`type: "javascript"`) before one that takes
        // any text there (`type: text`), as a value both accept is meant for
        // the specific one (WebDriver BiDi's `log.Entry`, dgtlrift/cddlc#157).
        // The order otherwise stays as written.
        let literals = |output: &IndexMap<SmolStr, TypeDef>, v: &EnumVariant| -> usize {
            match &v.ty {
                TypeRef::Named(n) => match output.get(n) {
                    Some(TypeDef::Struct(s)) if s.encoding == StructEncoding::Map => s
                        .fields
                        .iter()
                        .filter(|f| {
                            f.occurrence.is_required()
                                && f.constraints.iter().any(|c| matches!(c, Constraint::Eq(_)))
                        })
                        .count(),
                    _ => 0,
                },
                _ => 0,
            }
        };
        let enums: Vec<SmolStr> = self
            .output
            .iter()
            .filter(|(_, d)| matches!(d, TypeDef::Enum(_)))
            .map(|(n, _)| n.clone())
            .collect();
        for name in enums {
            let Some(TypeDef::Enum(e)) = self.output.get(&name) else {
                continue;
            };
            let mut keyed: Vec<(usize, EnumVariant)> = e
                .variants
                .iter()
                .map(|v| (literals(&self.output, v), v.clone()))
                .collect();
            if keyed.iter().all(|(n, _)| *n == 0) {
                continue;
            }
            keyed.sort_by(|a, b| b.0.cmp(&a.0));
            if let Some(TypeDef::Enum(e)) = self.output.get_mut(&name) {
                e.variants = keyed.into_iter().map(|(_, v)| v).collect();
            }
        }
        // A key that's an alias of `tstr` is `tstr`: backends hold text keys
        // as text whatever the key's name.
        // Each map's computed members, by position (`rest` first), whose key
        // is a named alias of `tstr`.
        let text_keyed: Vec<(SmolStr, Vec<KeyConstraints>)> = self
            .output
            .iter()
            .filter_map(|(name, def)| match def {
                TypeDef::Struct(st) => {
                    let at: Vec<KeyConstraints> = st
                        .rest
                        .iter()
                        .chain(&st.more_rests)
                        .enumerate()
                        .filter(|(_, r)| {
                            matches!(r.key_ty, TypeRef::Named(_)) && self.is_tstr(&r.key_ty, 0)
                        })
                        .map(|(i, r)| (i, self.alias_constraints(&r.key_ty, 0)))
                        .collect();
                    (!at.is_empty()).then(|| (name.clone(), at))
                }
                _ => None,
            })
            .collect();
        for (name, at) in text_keyed {
            if let Some(TypeDef::Struct(st)) = self.output.get_mut(&name) {
                for (i, r) in st
                    .rest
                    .iter_mut()
                    .chain(st.more_rests.iter_mut())
                    .enumerate()
                {
                    if let Some((_, cs)) = at.iter().find(|(j, _)| *j == i) {
                        r.key_constraints = cs.clone();
                        r.key_ty = TypeRef::Primitive(Primitive::Tstr);
                    }
                }
            }
        }

        // A group's entries are inlined where it is used (dgtlrift/cddlc#83);
        // groups aren't types, so one nothing refers to as a type is dropped
        // (`$$g` isn't an identifier in any target language).
        let root_name = self
            .module
            .rules
            .first()
            .map(|sr| sr.node.name.node.0.clone());
        let referenced: HashSet<SmolStr> = self.output.values().flat_map(collect_deps).collect();
        let unused_groups: Vec<SmolStr> = self
            .output
            .keys()
            .filter(|n| Some(*n) != root_name.as_ref() && !referenced.contains(*n))
            .filter(|n| self.group_alternatives(n).is_some())
            .cloned()
            .collect();
        // So are the types made for one (`<group>-alt1`, `<group>-<member>`)
        // that nothing else refers to.
        let rule_names: HashSet<SmolStr> = self
            .module
            .rules
            .iter()
            .map(|sr| sr.node.name.node.0.clone())
            .collect();
        let mut removed = unused_groups;
        let mut i = 0;
        while i < removed.len() {
            let n = removed[i].clone();
            self.output.shift_remove(&n);
            self.sources.types.shift_remove(&n);
            let referenced: HashSet<SmolStr> =
                self.output.values().flat_map(collect_deps).collect();
            let prefix = format!("{n}-");
            let orphans: Vec<SmolStr> = self
                .output
                .keys()
                .filter(|k| {
                    k.starts_with(&prefix) && !rule_names.contains(*k) && !referenced.contains(*k)
                })
                .cloned()
                .collect();
            removed.extend(orphans);
            i += 1;
        }

        // Variant names unique within each enum (`"Infinity"` / `"-Infinity"`
        // are `Infinity` / `MinusInfinity`, but `"a-b"` / `"a_b"` are both `AB`).
        for def in self.output.values_mut() {
            if let TypeDef::Enum(e) = def {
                let mut seen: HashSet<SmolStr> = HashSet::new();
                for (i, v) in e.variants.iter_mut().enumerate() {
                    if !seen.insert(v.name.clone()) {
                        let mut name: SmolStr = format!("{}{i}", v.name).into();
                        while seen.contains(&name) {
                            name = format!("{name}_").into();
                        }
                        seen.insert(name.clone());
                        v.name = name;
                    }
                }
            }
        }

        // Pass 4: topological sort
        let sorted = topo_sort(&self.output)?;

        let root: SmolStr = self
            .module
            .rules
            .first()
            .map(|sr| sr.node.name.node.0.clone())
            .unwrap_or_default();

        let mut ir = IrModule::new(
            self.module
                .source_path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "module".into()),
            root,
        );
        for name in sorted {
            if let Some(def) = self.output.swap_remove(&name) {
                ir.insert(name, def);
            }
        }
        ir.sources = std::mem::take(&mut self.sources);

        Ok(LowerResult {
            module: ir,
            warnings: std::mem::take(&mut self.warnings),
        })
    }

    // ── Rule dispatch ─────────────────────────────────────────────────────────

    fn lower_rule(&mut self, rule: &'m Rule) -> Result<(), IrError> {
        let name: SmolStr = rule.name.node.0.clone();

        // Extract pragma metadata
        let mut meta = PragmaMeta::from_pragmas(&rule.pragmas);
        // An `@doc` pragma wins; otherwise the comments written above the rule
        // (dgtlrift/cddlc#8).
        if meta.doc.is_none() {
            meta.doc = rule.doc.clone();
        }
        if let Some(s) = &rule.source {
            self.sources.types.insert(name.clone(), s.into());
        }

        match &rule.kind {
            RuleKind::Type { ty, extend: false } => {
                let def = self.lower_type_rule(&name, &ty.node, &meta)?;
                self.output.insert(name, def);
            }
            RuleKind::Type { ty, extend: true } => {
                // `$$g //= ( a: uint )` adds to a group (dgtlrift/cddlc#83).
                match single_type2(&ty.node) {
                    Some(Type2::Group(g)) => self.lower_group_extend(&name, &g.node.choices)?,
                    _ => self.lower_type_extend(&name, &ty.node)?,
                }
            }
            RuleKind::Group {
                group,
                extend: false,
            } => {
                // `t = (int / uint)` is a parenthesized type, not a group.
                let expanded = self.expand_groups(&name, &group.node.choices, false)?;
                let def = match expanded.as_slice() {
                    [gc] if matches!(gc.entries.as_slice(), [e]
                        if e.node.occurrence.is_none() && matches!(e.node.kind, MemberKind::Type(_))) =>
                    {
                        let MemberKind::Type(ty) = &gc.entries[0].node.kind else {
                            unreachable!()
                        };
                        self.lower_type_rule(&name, &ty.node, &meta)?
                    }
                    // A group rule with `(` — treat as struct
                    _ => self.lower_group_as_struct(&name, &group.node.choices, &meta)?,
                };
                self.output.insert(name, def);
            }
            RuleKind::Group {
                group,
                extend: true,
            } => {
                self.lower_group_extend(&name, &group.node.choices)?;
            }
        }
        Ok(())
    }

    // ── Type rule lowering ────────────────────────────────────────────────────

    fn lower_type_rule(
        &mut self,
        name: &str,
        ty: &Type,
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        let simplified = self.without_parens(ty, name, true)?;
        let ty = &simplified;
        // A type with multiple choices → Enum
        if ty.choices.len() > 1 {
            return self.lower_as_enum(name, ty, meta);
        }

        let t1 = &ty.choices[0].node;

        // Classify the base type2
        match &t1.base.node {
            // Map → Struct; `{ ... } .and other` has the other map's members
            // too.
            Type2::Map(group) => {
                for op in &t1.ops {
                    if let cddlc_parser::TypeOp::Control { op: ctl, operand } = op {
                        if let (cddlc_parser::CtlOp::And, Type2::Typename { name: other, args }) =
                            (&ctl.node, &operand.node)
                        {
                            if args.is_empty() {
                                self.and_merges.push((name.into(), other.node.0.clone()));
                            }
                        }
                    }
                }
                self.lower_map_as_struct(name, &group.node.choices, meta)
            }

            // Array → ArrayDef or StructDef (tuple-style)
            Type2::Array(group) => self.lower_array_type(name, &group.node.choices, meta),

            // A tag inside a tag (`#6.55801(#6.1668547250('BOR'))`, RFC 9277):
            // the rule's one tag slot holds the outer tag, so the inner one is
            // a rule of its own, which this one aliases (dgtlrift/cddlc#519).
            Type2::Tagged { .. } | Type2::TaggedBy { .. } if meta.tag.is_some() => {
                let mut inst: SmolStr = format!("{name}-inner").into();
                while self.output.contains_key(&inst) || self.known_rules.contains(&inst) {
                    inst = format!("{inst}-type").into();
                }
                self.known_rules.insert(inst.clone());
                let inner_meta = PragmaMeta {
                    tag: None,
                    doc: None,
                    deprecated: false,
                    ..meta.clone()
                };
                let def = self.lower_type_rule(&inst, ty, &inner_meta)?;
                self.output.insert(inst.clone(), def);
                Ok(TypeDef::Alias(AliasDef {
                    name: name.into(),
                    ty: TypeRef::Named(inst),
                    constraints: Vec::new(),
                    tagged: meta.tag,
                    doc: meta.doc.clone(),
                    deprecated: meta.deprecated,
                }))
            }

            // Tagged type: #6.NN(inner)
            Type2::Tagged { tag, inner } => {
                let cbor_tag = CborTag(*tag);
                let mut inner_meta = meta.clone();
                inner_meta.tag = Some(cbor_tag);
                self.lower_tagged_type(name, &inner.node, &inner_meta)
            }

            // A tag number given as a type (RFC 9682 §3.2, dgtlrift/cddlc#137):
            // one number is that tag; any other is any tag, as `#6` is.
            Type2::TaggedBy { tag, inner } => match self.tag_number(&tag.node, 0) {
                Some(n) => {
                    let mut inner_meta = meta.clone();
                    inner_meta.tag = Some(CborTag(n));
                    self.lower_tagged_type(name, &inner.node, &inner_meta)
                }
                None => {
                    let constraints = self.tag_numbers_constraint(&tag.node, &inner.node, name)?;
                    Ok(TypeDef::Alias(AliasDef {
                        name: name.into(),
                        ty: TypeRef::Primitive(Primitive::Any),
                        constraints,
                        tagged: meta.tag,
                        doc: meta.doc.clone(),
                        deprecated: meta.deprecated,
                    }))
                }
            },

            // Typename reference — alias or forward ref
            Type2::Typename {
                name: ref_name,
                args,
            } => {
                if args.is_empty() {
                    self.lower_alias(name, ref_name.node.as_str(), t1, meta)
                } else {
                    // Generic instantiation
                    self.lower_generic_instance(name, ref_name.node.as_str(), args, meta)
                }
            }

            // Value literal used as a type → single-variant enum / alias,
            // or (with a chained range/control op) a constrained alias, e.g.
            // `byte = 0..255`.
            Type2::Value(v) => {
                let lit = lower_value(v);
                let mut constraints = Vec::new();
                if t1.ops.is_empty() {
                    constraints.push(Constraint::Eq(lit.clone()));
                } else {
                    for op in &t1.ops {
                        let cs =
                            self.lower_op(op, &t1.base.node, name, meta.regex_hook.as_deref(), 0)?;
                        constraints.extend(cs);
                    }
                }
                let def = AliasDef {
                    name: name.into(),
                    ty: literal_to_typeref(&lit),
                    constraints,
                    tagged: meta.tag,
                    doc: meta.doc.clone(),
                    deprecated: meta.deprecated,
                };
                Ok(TypeDef::Alias(def))
            }

            // `#mt.ai` → the type it stands for (RFC 8610 §3.6)
            Type2::MajorType(..) | Type2::SimpleBy(_) => {
                let (ty, constraints) = match &t1.base.node {
                    Type2::SimpleBy(arg) => self.simple_by(&arg.node, name),
                    Type2::MajorType(mt, ai) => major_type(*mt, *ai),
                    _ => unreachable!(),
                };
                Ok(TypeDef::Alias(AliasDef {
                    name: name.into(),
                    ty,
                    constraints,
                    tagged: meta.tag,
                    doc: meta.doc.clone(),
                    deprecated: meta.deprecated,
                }))
            }

            // Any → alias to Any
            Type2::Any => Ok(TypeDef::Alias(AliasDef {
                name: name.into(),
                ty: TypeRef::Primitive(Primitive::Any),
                constraints: vec![],
                tagged: meta.tag,
                doc: meta.doc.clone(),
                deprecated: meta.deprecated,
            })),

            Type2::Unwrap(ident) => Ok(TypeDef::Alias(AliasDef {
                name: name.into(),
                ty: match self.unwrap_tag(ident.node.as_str(), name)? {
                    Some(content) => content,
                    None => TypeRef::Named(ident.node.0.clone()),
                },
                constraints: vec![],
                tagged: meta.tag,
                doc: meta.doc.clone(),
                deprecated: meta.deprecated,
            })),

            // Group / Paren — treat same as map
            Type2::Group(group) => self.lower_map_as_struct(name, &group.node.choices, meta),

            // `&colors`, `&( red: 1, green: 2 )` — RFC 8610 §3.9: the choice of
            // the group's member values (dgtlrift/cddlc#85).
            Type2::EnumTypename { .. } | Type2::EnumGroup(_) => {
                let values = self.enumeration_values(name, &t1.base.node)?;
                self.lower_type_rule(name, &values, meta)
            }
        }
    }

    // ── Enum (type choice) ────────────────────────────────────────────────────

    fn lower_as_enum(
        &mut self,
        name: &str,
        ty: &Type,
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        let mut variants = Vec::new();
        for (i, choice) in ty.choices.iter().enumerate() {
            let mut t2 = &choice.node.base.node;
            // A parenthesized alternative is the type inside: RFC 9171's
            // `crc-value = (bstr .size 2) / (bstr .size 4)` was two `any`s
            // (dgtlrift/cddlc#441). Its control operators go as an
            // unparenthesized alternative's do.
            while let (Type2::Group(g), true) = (t2, choice.node.ops.is_empty()) {
                match paren_type_of(&g.node).map(|t| t.choices.as_slice()) {
                    Some([inner]) => t2 = &inner.node.base.node,
                    _ => break,
                }
            }
            let (var_name, type_ref, constraints) = self.classify_enum_variant(t2, i, name)?;
            variants.push(EnumVariant {
                name: var_name,
                ty: type_ref,
                constraints,
            });
        }
        Ok(TypeDef::Enum(EnumDef {
            name: name.into(),
            variants,
            tagged: meta.tag,
            doc: meta.doc.clone(),
            deprecated: meta.deprecated,
        }))
    }

    fn classify_enum_variant(
        &mut self,
        t2: &Type2,
        index: usize,
        rule_name: &str,
    ) -> Result<(SmolStr, TypeRef, Vec<Constraint>), IrError> {
        match t2 {
            Type2::Value(Value::Text(s)) => {
                let var_name = literal_variant_name(s);
                let lit = LiteralValue::Text(s.clone());
                Ok((
                    var_name.into(),
                    TypeRef::Primitive(Primitive::Tstr),
                    vec![Constraint::Eq(lit)],
                ))
            }
            Type2::Value(Value::Uint(n)) => {
                let lit = LiteralValue::Uint(*n);
                Ok((
                    format!("Variant{n}").into(),
                    TypeRef::Primitive(Primitive::Uint),
                    vec![Constraint::Eq(lit)],
                ))
            }
            Type2::Value(Value::Int(n)) => {
                let lit = LiteralValue::Int(*n);
                Ok((
                    format!("Variant{n}").into(),
                    TypeRef::Primitive(Primitive::Int),
                    vec![Constraint::Eq(lit)],
                ))
            }
            // A generic's instance (`extension-block-use<6, embedded-cbor<x>>`,
            // RFC 9171) is a type of its own, `<rule>-alt<i>`: it was the
            // generic itself, which no backend emits.
            Type2::Typename { name, args } if !args.is_empty() => {
                let mut inst: SmolStr = format!("{rule_name}-alt{index}").into();
                while self.output.contains_key(&inst) || self.known_rules.contains(&inst) {
                    inst = format!("{inst}-type").into();
                }
                self.known_rules.insert(inst.clone());
                let def = self.lower_generic_instance(
                    &inst,
                    name.node.as_str(),
                    args,
                    &PragmaMeta::default(),
                )?;
                self.output.insert(inst.clone(), def);
                Ok((
                    format!("{}{index}", pascal_case(name.node.as_str())).into(),
                    TypeRef::Named(inst),
                    vec![],
                ))
            }
            Type2::Typename { name, .. } => {
                let n = name.node.as_str();
                let tr = self.resolve_typeref(n, rule_name)?;
                // `nint` is a negative integer, as an alternative too
                // (dgtlrift/cddlc#136).
                let constraints = if n == "nint" {
                    major_type(1, None).1
                } else {
                    vec![]
                };
                Ok((pascal_case(n).into(), tr, constraints))
            }
            // An inline array or map (`null / [a, b]`, `{ + text => text } / null`)
            // is a type of its own, `<rule>-alt<i>`, as a member's is
            // (dgtlrift/cddlc#138).
            Type2::Array(group) | Type2::Map(group) => {
                let mut name: SmolStr = format!("{rule_name}-alt{index}").into();
                while self.output.contains_key(&name) || self.known_rules.contains(&name) {
                    name = format!("{name}-type").into();
                }
                self.known_rules.insert(name.clone());
                let meta = PragmaMeta::default();
                let def = if matches!(t2, Type2::Array(_)) {
                    self.lower_array_type(&name, &group.node.choices, &meta)?
                } else {
                    self.lower_map_as_struct(&name, &group.node.choices, &meta)?
                };
                self.output.insert(name.clone(), def);
                Ok((
                    format!("Variant{index}").into(),
                    TypeRef::Named(name),
                    vec![],
                ))
            }
            _ => Ok((
                format!("Variant{index}").into(),
                TypeRef::Primitive(Primitive::Any),
                vec![],
            )),
        }
    }

    // ── Struct (named map) ────────────────────────────────────────────────────

    fn lower_map_as_struct(
        &mut self,
        name: &str,
        choices: &[GroupChoice],
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        self.lower_struct(name, choices, meta, true)
    }

    /// A struct from a group's members: a map's (`map`), or a record's, whose
    /// members may repeat.
    fn lower_struct(
        &mut self,
        name: &str,
        choices: &[GroupChoice],
        meta: &PragmaMeta,
        map: bool,
    ) -> Result<TypeDef, IrError> {
        let expanded = self.expand_groups(name, choices, false)?;
        if expanded.len() > 1 {
            return self.lower_alternatives(name, &expanded, meta, false);
        }
        let choices = expanded.as_slice();
        // A map whose only member has a computed key (`{ * tstr => uint }`) is a
        // table: any number of entries whose keys and values have the given
        // types (RFC 8610 §3.5.1, dgtlrift/cddlc#82).
        if let [gc] = choices {
            if let [entry] = gc.entries.as_slice() {
                if let MemberKind::KeyValue { key, value, .. } = &entry.node.kind {
                    if let cddlc_parser::MemberKey::Type(key_ty) = &key.node {
                        return self.lower_table(name, entry, key_ty, &value.node, meta);
                    }
                }
            }
        }

        // For now we take the first (and usually only) group choice.
        // Group choices (//= extensions) are handled by lower_group_extend.
        // A member with a computed key holds the map's other entries
        // (`{ a: uint, * tstr => any }`, dgtlrift/cddlc#82).
        let mut fields = Vec::new();
        let mut computed = Vec::new();
        for orig in choices.iter().flat_map(|gc| gc.entries.iter()) {
            let e = &self.literal_key(orig);
            match &e.node.kind {
                MemberKind::KeyValue { key, value, .. }
                    if matches!(key.node, cddlc_parser::MemberKey::Type(_)) =>
                {
                    let cddlc_parser::MemberKey::Type(key_ty) = &key.node else {
                        unreachable!()
                    };
                    computed.push(self.lower_computed_entry(name, e, key_ty, &value.node, meta)?);
                }
                // The entry as written: lower_member_entry resolves its key
                // itself, and names an integer label after its rule.
                _ => fields.push(self.lower_member_entry(orig, name)?),
            }
        }
        // A map holds a key at most once (RFC 8610 §3.5), so a member that may
        // repeat (`* b: tstr`) is optional, and one that must appear (`+ b`)
        // is required (dgtlrift/cddlc#184).
        for f in fields.iter_mut().filter(|_| map) {
            if !f.occurrence.is_repeated() {
                continue;
            }
            let (min, max) = match &f.occurrence {
                Occurrence::OneOrMore { .. } => (1, None),
                Occurrence::Bounded { min, max, .. } => (*min, *max),
                _ => (0, None),
            };
            if min > 1 {
                return Err(IrError::Unsupported {
                    rule: name.into(),
                    reason: format!(
                        "member '{}' must appear {min} times, but a map holds a key once",
                        f.name
                    ),
                });
            }
            let _ = max;
            let (occ, what) = if min == 1 {
                (Occurrence::Required, "required")
            } else {
                (Occurrence::Optional, "optional")
            };
            self.warnings.push(IrWarning {
                rule: Some(name.to_owned()),
                message: format!(
                    "member '{}' may repeat, but a map holds a key once: it's {what}",
                    f.name
                ),
                kind: crate::error::IrWarningKind::RepeatedMapMember,
            });
            f.occurrence = occ;
        }
        // Each member with a computed key holds the entries that go to it:
        // `extra`, then `extra_2`, `extra_3`, ... (`extra_entries`, ... when a
        // named member is already called `extra`; dgtlrift/cddlc#136).
        let taken = |n: &str| fields.iter().any(|f: &FieldDef| f.name == n);
        let base = if taken("extra") {
            "extra_entries"
        } else {
            "extra"
        };
        let mut rests = computed
            .into_iter()
            .enumerate()
            .map(|(i, (key_ty, val_ty, occurrence))| {
                let mut n = if i == 0 {
                    base.to_string()
                } else {
                    format!("{base}_{}", i + 1)
                };
                while taken(&n) {
                    n.push('_');
                }
                MapRest {
                    name: n.into(),
                    key_ty,
                    key_constraints: Vec::new(),
                    val_ty,
                    occurrence,
                }
            })
            .collect::<Vec<_>>()
            .into_iter();
        let rest = rests.next();
        let more_rests: Vec<MapRest> = rests.collect();

        Ok(TypeDef::Struct(StructDef {
            name: name.into(),
            fields,
            encoding: StructEncoding::Map,
            rest,
            more_rests,
            tagged: meta.tag,
            dcbor: false,
            doc: meta.doc.clone(),
            deprecated: meta.deprecated,
        }))
    }

    /// Whether `ty` is `tstr`, directly or through aliases.
    /// The constraints of `ty`'s aliases, outermost first.
    fn alias_constraints(&self, ty: &TypeRef, depth: usize) -> Vec<Constraint> {
        match ty {
            TypeRef::Named(n) if depth <= 8 => match self.output.get(n.as_str()) {
                Some(TypeDef::Alias(a)) => {
                    let mut cs = a.constraints.clone();
                    cs.extend(self.alias_constraints(&a.ty, depth + 1));
                    cs
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn is_tstr(&self, ty: &TypeRef, depth: usize) -> bool {
        match ty {
            TypeRef::Primitive(Primitive::Tstr) => true,
            TypeRef::Named(n) if depth <= 8 => matches!(
                self.output.get(n.as_str()),
                Some(TypeDef::Alias(a)) if self.is_tstr(&a.ty, depth + 1)
            ),
            _ => false,
        }
    }

    /// Whether `ty` is text, an integer, or a choice (or enum) of them.
    fn is_scalar_key(&self, ty: &TypeRef, depth: usize) -> bool {
        if depth > 8 {
            return false;
        }
        match ty {
            TypeRef::Primitive(Primitive::Tstr | Primitive::Uint | Primitive::Int) => true,
            TypeRef::Choice(alts) => alts.iter().all(|a| self.is_scalar_key(a, depth + 1)),
            TypeRef::Named(n) => match self.output.get(n.as_str()) {
                Some(TypeDef::Alias(a)) => self.is_scalar_key(&a.ty, depth + 1),
                Some(TypeDef::Enum(e)) => e
                    .variants
                    .iter()
                    .all(|v| self.is_scalar_key(&v.ty, depth + 1)),
                _ => false,
            },
            _ => false,
        }
    }

    /// The entries of `choices` with each reference to a group (`g`), unwrapped
    /// map or array (`~base`), group socket (`$$g`) and parenthesized group
    /// replaced by the entries it stands for (RFC 8610 §2.1.2, §3.7, §3.9;
    /// dgtlrift/cddlc#83). In an array, a repeated group (`[* g]`) is left as is.
    fn expand_groups(
        &self,
        rule: &str,
        choices: &[GroupChoice],
        in_array: bool,
    ) -> Result<Vec<GroupChoice>, IrError> {
        let mut out = Vec::new();
        for gc in choices {
            for entries in self.expand_entries(rule, &gc.entries, in_array, 0)? {
                out.push(GroupChoice { entries });
            }
        }
        if out.len() > MAX_ALTERNATIVES {
            return Err(IrError::Unsupported {
                rule: rule.into(),
                reason: format!(
                    "more than {MAX_ALTERNATIVES} alternatives from group choices (`//`)"
                ),
            });
        }
        Ok(out)
    }

    /// The alternatives `entries` stands for: one list of entries each. A group
    /// choice (`g = ( a // b )`) used among other entries gives one alternative
    /// per choice, each with the other entries (RFC 8610 §2.2.2;
    /// dgtlrift/cddlc#84).
    fn expand_entries(
        &self,
        rule: &str,
        entries: &[Spanned<cddlc_parser::MemberEntry>],
        in_array: bool,
        depth: usize,
    ) -> Result<Vec<Vec<Spanned<cddlc_parser::MemberEntry>>>, IrError> {
        let unsupported = |reason: &str| IrError::Unsupported {
            rule: rule.into(),
            reason: reason.into(),
        };
        if depth > 16 {
            return Err(unsupported("a group that includes itself"));
        }
        let mut alts: Vec<Vec<Spanned<cddlc_parser::MemberEntry>>> = vec![Vec::new()];
        for e in entries {
            let plain = |alts: &mut Vec<Vec<_>>| {
                for a in alts.iter_mut() {
                    a.push(e.clone())
                }
            };
            let MemberKind::Type(ty) = &e.node.kind else {
                plain(&mut alts);
                continue;
            };
            let group = match single_type2(&ty.node) {
                Some(Type2::Typename { name, args }) if args.is_empty() => {
                    match self.group_alternatives(name.node.as_str()) {
                        Some(g) => g,
                        None => {
                            plain(&mut alts);
                            continue;
                        }
                    }
                }
                // A generic group (`interval<X>`): its members, the arguments
                // substituted as written (RFC 9165 Figure 1).
                Some(Type2::Typename { name, args }) => {
                    match self.generic_group_alternatives(name.node.as_str(), args) {
                        Some(g) => g,
                        None => {
                            plain(&mut alts);
                            continue;
                        }
                    }
                }
                Some(Type2::Unwrap(name)) => match self.unwrap_alternatives(name.node.as_str()) {
                    Some(g) => g,
                    // A tag's content is one item, not a group to splice:
                    // the entry is that type (dgtlrift/cddlc#435).
                    None if self.is_tag_rule(name.node.as_str()) => {
                        plain(&mut alts);
                        continue;
                    }
                    None => {
                        return Err(unsupported(
                            "`~` on a type other than a map, an array or a tag",
                        ))
                    }
                },
                Some(Type2::Group(g)) => g.node.choices.iter().map(|c| c.entries.clone()).collect(),
                _ => {
                    plain(&mut alts);
                    continue;
                }
            };
            let (optional, repeated) = match e.node.occurrence.as_ref().map(|o| &o.node) {
                None => (false, None),
                Some(AstOcc::Optional) => (true, None),
                // A repeated group: an array's is a later fix (dgtlrift/cddlc#90).
                Some(_) if in_array => {
                    plain(&mut alts);
                    continue;
                }
                Some(o) => (false, Some(occ_bounds(Some(o)))),
            };
            // The group's own alternatives, each expanded.
            let mut inner: Vec<Vec<Spanned<cddlc_parser::MemberEntry>>> = Vec::new();
            for g in &group {
                inner.extend(self.expand_entries(rule, g, in_array, depth + 1)?);
            }
            if inner.is_empty() {
                continue; // an empty group socket
            }
            // A group repeated in a map (`* g`, `+ (k: v)`, `* $$socket`;
            // dgtlrift/cddlc#135): its members, each repeated as the group is.
            // A map holds a key once, so a member with a fixed key may appear
            // at most once however the group repeats, which the map's lowering
            // works out from its occurrence (dgtlrift/cddlc#184); one with a
            // computed key holds as many entries as the repeats give. A group
            // choice repeated any number of times (`* (a // b)`) is any of its
            // alternatives' members, each so repeated.
            if let Some((min, max)) = repeated {
                if inner.len() > 1 && min > 0 {
                    return Err(unsupported(
                        "a group choice that must appear in a map (`+ (a // b)`)",
                    ));
                }
                let mut members: Vec<Spanned<cddlc_parser::MemberEntry>> = Vec::new();
                for m in inner.into_iter().flatten() {
                    let (m_min, m_max) = occ_bounds(m.node.occurrence.as_ref().map(|o| &o.node));
                    let mut m = m;
                    m.node.occurrence = bounds_occ(
                        min.saturating_mul(m_min),
                        max.zip(m_max).map(|(a, b)| a.saturating_mul(b)),
                    )
                    .map(|o| Spanned::new(o, m.span));
                    if !members.contains(&m) {
                        members.push(m);
                    }
                }
                inner = vec![members];
            }
            if optional {
                if inner.len() == 1 {
                    // `? g`: each of the group's members is optional.
                    for m in &mut inner[0] {
                        if m.node.occurrence.is_none() {
                            m.node.occurrence = Some(Spanned::new(AstOcc::Optional, m.span));
                        }
                    }
                } else {
                    // `? (a // b)`: none of them, or one.
                    inner.insert(0, Vec::new());
                }
            }
            let mut next = Vec::with_capacity(alts.len() * inner.len());
            for a in &alts {
                for g in &inner {
                    let mut combined = a.clone();
                    combined.extend(g.iter().cloned());
                    next.push(combined);
                }
            }
            if next.len() > MAX_ALTERNATIVES {
                return Err(unsupported(
                    "too many alternatives from group choices (`//`)",
                ));
            }
            alts = next;
        }
        Ok(alts)
    }

    /// The constraints a range or control operator puts on `base`. Those that
    /// need the schema (`.within`, `.and`, `.bits`, `.plus`, `.cat`) are lowered
    /// here; the others in [`lower_type_op`] (dgtlrift/cddlc#86).
    fn lower_op(
        &mut self,
        op: &cddlc_parser::TypeOp,
        base: &Type2,
        rule: &str,
        hook: Option<&str>,
        depth: usize,
    ) -> Result<Vec<Constraint>, IrError> {
        use cddlc_parser::{CtlOp, TypeOp};
        let TypeOp::Control { op: ctl, operand } = op else {
            return lower_type_op(op, base, rule, hook, &mut self.warnings);
        };
        let operand = &operand.node;
        let unchecked = |this: &mut Self, what: String| {
            this.warnings.push(IrWarning {
                rule: Some(rule.to_owned()),
                message: format!("{what} isn't checked by cddlc validate or generated code"),
                kind: crate::error::IrWarningKind::UncheckedControlOp,
            });
            Ok(vec![])
        };
        match &ctl.node {
            // `T .within U` / `T .and U` (RFC 8610 §3.8.5): a value of both, so U's
            // constraints too.
            CtlOp::Within | CtlOp::And => {
                let name = if matches!(ctl.node, CtlOp::Within) {
                    ".within"
                } else {
                    ".and"
                };
                match self.type_constraints(operand, rule, hook, depth) {
                    Some(cs) => cs,
                    None => unchecked(self, format!("'{name}' with this operand")),
                }
            }
            // `uint .bits flags` (RFC 8610 §3.8.2): the bit numbers the operand's
            // values name are the only ones that may be set.
            CtlOp::Bits => match self.bit_numbers(operand, rule) {
                Some(bits) => Ok(vec![Constraint::Bits(bits)]),
                None => unchecked(self, "'.bits' with this operand".into()),
            },
            // `1 .plus 2`, `"a" .cat "b"` and `"a" .det "b"` (RFC 9165 §2)
            // compute a literal, from literals or rules that are one.
            CtlOp::Other(name) if name == "plus" || name == "cat" || name == "det" => {
                let a = self.const_value_of(base, depth);
                let b = self.const_value_of(operand, depth);
                match (a, b) {
                    (Some(a), Some(b)) => match fold_computed(name, a, b) {
                        Some(v) => Ok(vec![Constraint::Eq(v)]),
                        None => Err(IrError::InvalidControlOp {
                            op: format!(".{name}"),
                            ty: "operands of these kinds".into(),
                            rule: rule.to_owned(),
                        }),
                    },
                    _ => unchecked(
                        self,
                        format!("'.{name}' on a type that isn't one literal value"),
                    ),
                }
            }
            // `tstr .abnf grammar` (RFC 9165 §3): checked by validate, and by
            // generated code as a regular expression when the grammar has one.
            CtlOp::Other(name) if name == "abnf" || name == "abnfb" => {
                let src = match self.const_value_of(operand, depth) {
                    Some(LiteralValue::Text(t)) => t,
                    Some(LiteralValue::Bytes(b)) => match String::from_utf8(b) {
                        Ok(t) => t,
                        Err(_) => {
                            return Err(IrError::InvalidAbnf {
                                op: format!(".{name}"),
                                rule: rule.to_owned(),
                                reason: "the ABNF isn't UTF-8".into(),
                            })
                        }
                    },
                    _ => {
                        return unchecked(
                            self,
                            format!("'.{name}' whose ABNF isn't a string cddlc can work out"),
                        )
                    }
                };
                let grammar =
                    crate::abnf::Grammar::parse(&src).map_err(|reason| IrError::InvalidAbnf {
                        op: format!(".{name}"),
                        rule: rule.to_owned(),
                        reason,
                    })?;
                let text = matches!(base, Type2::Typename { name: t, args } if args.is_empty()
                    && Primitive::from_prelude(t.node.as_str()) == Some(Primitive::Tstr));
                let mut out = vec![Constraint::Abnf {
                    grammar: src,
                    bytes: name == "abnfb",
                }];
                match grammar.to_regexp() {
                    Some(pattern) if text => out.push(Constraint::Regexp {
                        pattern,
                        hook: hook.map(str::to_owned),
                    }),
                    _ => self.warn_once(
                        rule,
                        format!(
                            "'.{name}' is checked by cddlc validate, not by generated code \
                             (its grammar is recursive, goes beyond ASCII, or applies to bytes)"
                        ),
                    ),
                }
                Ok(out)
            }
            // `T .feature "name"` (RFC 9165 §4) is `T`: the feature only names what
            // the schema uses.
            CtlOp::Other(name) if name == "feature" => Ok(vec![]),
            // RFC 9741: text holding bytes, an integer or JSON that matches the
            // operand (`tstr .b64u (bstr .size 32)`).
            CtlOp::Other(name) if TextEncoding::from_control(name).is_some() => {
                let encoding = TextEncoding::from_control(name).expect("checked");
                match self.controller(operand, rule, hook, depth) {
                    Some(Ok((ty, constraints))) => {
                        self.warnings.push(IrWarning {
                            rule: Some(rule.to_owned()),
                            message: format!(
                                "'{}' is checked by cddlc validate, not by generated code",
                                encoding.control()
                            ),
                            kind: crate::error::IrWarningKind::UncheckedControlOp,
                        });
                        Ok(vec![Constraint::TextEncoded {
                            encoding,
                            ty: Box::new(ty),
                            constraints,
                        }])
                    }
                    Some(Err(e)) => Err(e),
                    None => unchecked(self, format!("'.{name}' with this operand")),
                }
            }
            CtlOp::Other(name) if name == "printf" || name == "join" => {
                unchecked(self, format!("'.{name}'"))
            }
            _ => lower_type_op(op, base, rule, hook, &mut self.warnings),
        }
    }

    /// The type and constraints of a control operator's operand that is itself a
    /// type (`bstr`, `digest`, `(bstr .size 32)`, `1..10`). `None` when cddlc
    /// can't reduce it to one.
    fn controller(
        &mut self,
        t2: &Type2,
        rule: &str,
        hook: Option<&str>,
        depth: usize,
    ) -> Option<Result<(TypeRef, Vec<Constraint>), IrError>> {
        if depth > 8 {
            return None;
        }
        match t2 {
            Type2::Typename { args, .. } if args.is_empty() => Some(
                crate::lower_constraints::lower_type2_to_typeref(t2, rule).map(|t| (t, vec![])),
            ),
            Type2::Value(v) => {
                let lit = lower_value(v);
                let p = match &lit {
                    LiteralValue::Uint(_) => Primitive::Uint,
                    LiteralValue::Int(_) => Primitive::Int,
                    LiteralValue::Float(_) => Primitive::Float,
                    LiteralValue::Text(_) => Primitive::Tstr,
                    LiteralValue::Bytes(_) => Primitive::Bstr,
                    LiteralValue::Bool(_) => Primitive::Bool,
                    LiteralValue::Null => Primitive::Null,
                };
                Some(Ok((TypeRef::Primitive(p), vec![Constraint::Eq(lit)])))
            }
            Type2::Group(g) => {
                let [gc] = strip_parens(&g.node).choices.as_slice() else {
                    return None;
                };
                let [e] = gc.entries.as_slice() else {
                    return None;
                };
                let MemberKind::Type(t) = &e.node.kind else {
                    return None;
                };
                if e.node.occurrence.is_some() {
                    return None;
                }
                let [t1] = t.node.choices.as_slice() else {
                    return None;
                };
                let t1 = &t1.node;
                let (ty, mut cs) = match self.controller(&t1.base.node, rule, hook, depth + 1)? {
                    Ok(x) => x,
                    Err(e) => return Some(Err(e)),
                };
                // In a range (`0..10`) the literal is a bound, not the value.
                if t1
                    .ops
                    .iter()
                    .any(|o| matches!(o, cddlc_parser::TypeOp::Range { .. }))
                {
                    cs.retain(|c| !matches!(c, Constraint::Eq(_)));
                }
                for op in &t1.ops {
                    match self.lower_op(op, &t1.base.node, rule, hook, depth + 1) {
                        Ok(more) => cs.extend(more),
                        Err(e) => return Some(Err(e)),
                    }
                }
                Some(Ok((ty, cs)))
            }
            _ => None,
        }
    }

    /// The constraints the type `t2` puts on a value: a literal, a parenthesized
    /// or named type with ranges or control operators. `None` when cddlc can't
    /// reduce it to constraints.
    fn type_constraints(
        &mut self,
        t2: &Type2,
        rule: &str,
        hook: Option<&str>,
        depth: usize,
    ) -> Option<Result<Vec<Constraint>, IrError>> {
        if depth > 8 {
            return None;
        }
        let ty: Type =
            match t2 {
                Type2::Value(v) => return Some(Ok(vec![Constraint::Eq(lower_value(v))])),
                Type2::Group(g) => match strip_parens(&g.node).choices.as_slice() {
                    [gc] => match gc.entries.as_slice() {
                        [e] if e.node.occurrence.is_none() => match &e.node.kind {
                            MemberKind::Type(t) => t.node.clone(),
                            _ => return None,
                        },
                        _ => return None,
                    },
                    _ => return None,
                },
                Type2::Typename { name, args } if args.is_empty() => {
                    if Primitive::from_prelude(name.node.as_str()).is_some() {
                        return Some(Ok(vec![])); // `.and uint`: no constraint of its own
                    }
                    let r =
                        self.module.rules.iter().map(|sr| &sr.node).find(|r| {
                            r.name.node.0 == name.node.0 && r.generic_params.is_empty()
                        })?;
                    match &r.kind {
                        RuleKind::Type { ty, extend: false } => ty.node.clone(),
                        _ => return None,
                    }
                }
                _ => return None,
            };
        let [t1] = ty.choices.as_slice() else {
            return None;
        };
        let t1 = &t1.node;
        if t1.ops.is_empty() {
            return self.type_constraints(&t1.base.node, rule, hook, depth + 1);
        }
        let mut out = Vec::new();
        for op in &t1.ops {
            match self.lower_op(op, &t1.base.node, rule, hook, depth + 1) {
                Ok(cs) => out.extend(cs),
                Err(e) => return Some(Err(e)),
            }
        }
        Some(Ok(out))
    }

    /// The bit numbers a `.bits` operand names: the unsigned integer values of
    /// a group's members (`&( a: 0, b: 1 )`, `flags` with `flags = &(...)`).
    fn bit_numbers(&self, operand: &Type2, rule: &str) -> Option<Vec<u64>> {
        let values =
            match operand {
                Type2::EnumGroup(_) | Type2::EnumTypename { .. } => {
                    self.enumeration_values(rule, operand).ok()?
                }
                Type2::Value(Value::Uint(n)) => return Some(vec![*n]),
                Type2::Typename { name, args } if args.is_empty() => {
                    let r =
                        self.module.rules.iter().map(|sr| &sr.node).find(|r| {
                            r.name.node.0 == name.node.0 && r.generic_params.is_empty()
                        })?;
                    match &r.kind {
                        RuleKind::Type { ty, extend: false } => ty.node.clone(),
                        RuleKind::Group { .. } => self
                            .enumeration_values(
                                rule,
                                &Type2::EnumTypename {
                                    name: name.clone(),
                                    args: vec![],
                                },
                            )
                            .ok()?,
                        _ => return None,
                    }
                }
                _ => return None,
            };
        let mut bits = Vec::new();
        for c in &values.choices {
            match &c.node.base.node {
                Type2::Value(Value::Uint(n)) if c.node.ops.is_empty() => bits.push(*n),
                Type2::EnumGroup(_) | Type2::EnumTypename { .. } | Type2::Typename { .. }
                    if c.node.ops.is_empty() =>
                {
                    bits.extend(self.bit_numbers(&c.node.base.node, rule)?);
                }
                _ => return None,
            }
        }
        bits.sort_unstable();
        bits.dedup();
        Some(bits)
    }

    /// A named type (`base`, made unique) for an enumeration used in place.
    fn enumeration_type(&mut self, base: &str, t2: &Type2) -> Result<TypeRef, IrError> {
        let mut name: SmolStr = base.into();
        while self.output.contains_key(&name) || self.known_rules.contains(&name) {
            name = format!("{name}-type").into();
        }
        self.known_rules.insert(name.clone());
        let values = self.enumeration_values(&name, t2)?;
        let def = self.lower_type_rule(&name, &values, &PragmaMeta::default())?;
        self.output.insert(name.clone(), def);
        Ok(TypeRef::Named(name))
    }

    /// The type an enumeration (`&colors`, `&( red: 1, green: 2 )`) stands
    /// for: the choice of the values of the group's members (RFC 8610 §3.9).
    fn enumeration_values(&self, rule: &str, t2: &Type2) -> Result<Type, IrError> {
        let unsupported = |reason: String| IrError::Unsupported {
            rule: rule.into(),
            reason,
        };
        let choices: Vec<GroupChoice> = match t2 {
            Type2::EnumGroup(g) => g.node.choices.clone(),
            Type2::EnumTypename { name, args } if args.is_empty() => {
                match self.group_alternatives(name.node.as_str()) {
                    Some(alts) => alts
                        .into_iter()
                        .map(|entries| GroupChoice { entries })
                        .collect(),
                    None => {
                        return Err(unsupported(format!(
                            "`&{}`: an enumeration of a type, not a group",
                            name.node.as_str()
                        )))
                    }
                }
            }
            _ => return Err(unsupported("an enumeration of a generic group".into())),
        };
        let mut values: Vec<Spanned<Type1>> = Vec::new();
        for gc in self.expand_groups(rule, &choices, false)? {
            for e in &gc.entries {
                let ty = match &e.node.kind {
                    MemberKind::KeyValue { value, .. } => &value.node,
                    MemberKind::Type(t) => &t.node,
                };
                values.extend(ty.choices.iter().cloned());
            }
        }
        if values.is_empty() {
            return Err(unsupported("an enumeration of an empty group".into()));
        }
        Ok(Type { choices: values })
    }

    /// A map or array with a choice between groups (`{ a: uint // b: tstr }`):
    /// a choice between one map or array per alternative, named
    /// `<rule>-alt<n>` (RFC 8610 §2.2.2; dgtlrift/cddlc#84).
    fn lower_alternatives(
        &mut self,
        name: &str,
        choices: &[GroupChoice],
        meta: &PragmaMeta,
        in_array: bool,
    ) -> Result<TypeDef, IrError> {
        let mut variants = Vec::new();
        let tags = if in_array {
            None
        } else {
            discriminants(choices)
        };
        for (i, gc) in choices.iter().enumerate() {
            // `Command-browser.close` when the alternatives differ by a literal
            // member (`method: "browser.close"`), else `Command-alt1`.
            let variant: SmolStr = match &tags {
                Some(t) => t[i].as_str().into(),
                None => format!("alt{}", i + 1).into(),
            };
            let mut alt: SmolStr = format!("{name}-{variant}").into();
            while self.output.contains_key(&alt) || self.known_rules.contains(&alt) {
                alt = format!("{alt}-type").into();
            }
            self.known_rules.insert(alt.clone());
            let one = std::slice::from_ref(gc);
            let def = if in_array {
                self.lower_array_type(&alt, one, &PragmaMeta::default())?
            } else {
                self.lower_map_as_struct(&alt, one, &PragmaMeta::default())?
            };
            self.output.insert(alt.clone(), def);
            if let Some(src) = self.sources.types.get(name).cloned() {
                self.sources.types.insert(alt.clone(), src);
            }
            variants.push(EnumVariant {
                name: variant,
                ty: TypeRef::Named(alt),
                constraints: vec![],
            });
        }
        // When a map's alternatives take other entries (`* label => values`),
        // one takes another's member as one of them: `? ( 5 => bstr // 6 =>
        // bstr )`'s alternative without either took `{ 5: h'' }` (RFC 9052's
        // `header_map`, dgtlrift/cddlc#445). Then the one that requires more
        // members is tried first; stable, so equals keep their order.
        let takes_others = |v: &EnumVariant| match &v.ty {
            TypeRef::Named(n) => matches!(
                self.output.get(n),
                Some(TypeDef::Struct(s)) if s.rest.is_some() || !s.more_rests.is_empty()
            ),
            _ => false,
        };
        // Only then: elsewhere the first alternative stays the one a test
        // value is built from (RFC 8727's nested alternatives).
        if !in_array && variants.iter().any(takes_others) {
            let required = |v: &EnumVariant| match &v.ty {
                TypeRef::Named(n) => match self.output.get(n) {
                    Some(TypeDef::Struct(s)) => s
                        .fields
                        .iter()
                        .filter(|f| matches!(f.occurrence, Occurrence::Required))
                        .count(),
                    _ => 0,
                },
                _ => 0,
            };
            variants.sort_by_key(|v| std::cmp::Reverse(required(v)));
        }
        Ok(TypeDef::Enum(EnumDef {
            name: name.into(),
            variants,
            tagged: meta.tag,
            doc: meta.doc.clone(),
            deprecated: meta.deprecated,
        }))
    }

    /// The alternatives of the group named `name` (each a list of entries), when
    /// it is a group: a group rule, extensions with `//=`, or a group socket
    /// (`$$g`), which may have none. `None` when `name` is a type.
    /// A generic group rule's alternatives, with `args` substituted: `None`
    /// when `name` isn't a generic group taking that many arguments.
    fn generic_group_alternatives(
        &self,
        name: &str,
        args: &[Spanned<Type>],
    ) -> Option<Vec<Vec<Spanned<cddlc_parser::MemberEntry>>>> {
        let r = self.module.rules.iter().map(|sr| &sr.node).find(|r| {
            r.name.node.0 == name && r.generic_params.len() == args.len() && !args.is_empty()
        })?;
        let RuleKind::Group { group, .. } = &r.kind else {
            return None;
        };
        let group = strip_parens(&group.node);
        // `t<T> = (T / null)`: a parenthesized type, not a group of members.
        if let [gc] = group.choices.as_slice() {
            if let [e] = gc.entries.as_slice() {
                if e.node.occurrence.is_none() && matches!(e.node.kind, MemberKind::Type(_)) {
                    return None;
                }
            }
        }
        let map: crate::subst::Args = r
            .generic_params
            .iter()
            .zip(args)
            .map(|(p, a)| (p.node.0.to_string(), a.node.clone()))
            .collect();
        let g = crate::subst::group(group, &map);
        Some(g.choices.into_iter().map(|c| c.entries).collect())
    }

    fn group_alternatives(
        &self,
        name: &str,
    ) -> Option<Vec<Vec<Spanned<cddlc_parser::MemberEntry>>>> {
        let mut alts = Vec::new();
        let mut found = false;
        for sr in &self.module.rules {
            let r = &sr.node;
            if r.name.node.0 != name || !r.generic_params.is_empty() {
                continue;
            }
            found = true;
            let group = match &r.kind {
                RuleKind::Group { group, .. } => strip_parens(&group.node),
                RuleKind::Type { ty, .. } => match single_type2(&ty.node) {
                    Some(Type2::Group(g)) => strip_parens(&g.node),
                    _ => return None,
                },
            };
            // `t = (int / uint)`: a parenthesized type.
            if let [gc] = group.choices.as_slice() {
                if let [e] = gc.entries.as_slice() {
                    if e.node.occurrence.is_none() {
                        if let MemberKind::Type(t) = &e.node.kind {
                            if !matches!(
                                single_type2(&t.node),
                                Some(Type2::Typename { .. } | Type2::Unwrap(_))
                            ) {
                                return None;
                            }
                        }
                    }
                }
            }
            alts.extend(group.choices.iter().map(|c| c.entries.clone()));
        }
        (found || name.starts_with("$$")).then_some(alts)
    }

    /// The alternatives of the map or array type `~name` unwraps.
    fn unwrap_alternatives(
        &self,
        name: &str,
    ) -> Option<Vec<Vec<Spanned<cddlc_parser::MemberEntry>>>> {
        let rule = self
            .module
            .rules
            .iter()
            .map(|sr| &sr.node)
            .find(|r| r.name.node.0 == name && r.generic_params.is_empty())?;
        let RuleKind::Type { ty, extend: false } = &rule.kind else {
            return None;
        };
        match single_type2(&ty.node)? {
            Type2::Map(g) | Type2::Array(g) => {
                Some(g.node.choices.iter().map(|c| c.entries.clone()).collect())
            }
            _ => None,
        }
    }

    /// The rule `name`'s type when it's one tag (`#6.n(T)`, `#6.<n>(T)`), or
    /// the prelude's tag of that name (`time` is `#6.1(number)`).
    fn tag_rule(&self, name: &str) -> Option<TagRule<'_>> {
        if let Some(TypeRef::Tagged(_, inner)) = crate::prelude::prelude_typeref(name) {
            return Some(TagRule::Prelude(*inner));
        }
        let rule = self
            .module
            .rules
            .iter()
            .map(|sr| &sr.node)
            .find(|r| r.name.node.0 == name && r.generic_params.is_empty())?;
        let RuleKind::Type { ty, extend: false } = &rule.kind else {
            return None;
        };
        match single_type2(&ty.node)? {
            Type2::Tagged { inner, .. } | Type2::TaggedBy { inner, .. } => {
                Some(TagRule::Content(&inner.node))
            }
            _ => None,
        }
    }

    fn is_tag_rule(&self, name: &str) -> bool {
        self.tag_rule(name).is_some()
    }

    /// `~name` for a tag (RFC 8610 §3.7): its content's type, `None` when
    /// `name` isn't a tag (dgtlrift/cddlc#435). `~time` is `number`. A map or
    /// array content is a type of its own, `<name>-content`, made once.
    fn unwrap_tag(&mut self, name: &str, rule_name: &str) -> Result<Option<TypeRef>, IrError> {
        let content = match self.tag_rule(name) {
            None => return Ok(None),
            Some(TagRule::Prelude(tr)) => return Ok(Some(tr)),
            Some(TagRule::Content(t)) => t.clone(),
        };
        let inline = match single_type2(&content) {
            Some(Type2::Map(g)) => Some((false, g.node.choices.clone())),
            Some(Type2::Array(g)) => Some((true, g.node.choices.clone())),
            _ => None,
        };
        let Some((is_array, choices)) = inline else {
            return self.lower_type_single(&content, rule_name).map(Some);
        };
        let content_name: SmolStr = format!("{name}-content").into();
        if !self.output.contains_key(&content_name) && !self.known_rules.contains(&content_name) {
            self.known_rules.insert(content_name.clone());
            let meta = PragmaMeta::default();
            let def = if is_array {
                self.lower_array_type(&content_name, &choices, &meta)?
            } else {
                self.lower_map_as_struct(&content_name, &choices, &meta)?
            };
            self.output.insert(content_name.clone(), def);
        }
        Ok(Some(TypeRef::Named(content_name)))
    }

    /// Lower `{ occ K => V }` to a [`MapDef`].
    fn lower_table(
        &mut self,
        name: &str,
        entry: &Spanned<cddlc_parser::MemberEntry>,
        key_ty: &Type,
        val_ty: &Type,
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        let (key_ty, val_ty, occurrence) =
            self.lower_computed_entry(name, entry, key_ty, val_ty, meta)?;
        Ok(TypeDef::Map(MapDef {
            name: name.into(),
            key_ty,
            val_ty,
            occurrence,
            tagged: meta.tag,
            doc: meta.doc.clone(),
            deprecated: meta.deprecated,
        }))
    }

    /// The key type, value type and occurrence of a member with a computed key
    /// (`* tstr => uint`).
    fn lower_computed_entry(
        &mut self,
        name: &str,
        entry: &Spanned<cddlc_parser::MemberEntry>,
        key_ty: &Type,
        val_ty: &Type,
        meta: &PragmaMeta,
    ) -> Result<(TypeRef, TypeRef, Occurrence), IrError> {
        let me = &entry.node;
        // A `; @capacity` on the member wins over one on the rule.
        let mut occ_meta = PragmaMeta::from_pragmas(&me.pragmas);
        if occ_meta.capacity.is_none() {
            occ_meta.capacity = meta.capacity;
        }
        let occurrence =
            self.lower_occurrence(me.occurrence.as_ref().map(|o| &o.node), name, &occ_meta);
        // A parenthesised key, `* (int / tstr) => any` (RFC 9203), is the type
        // it wraps.
        let key_ty = paren_type(key_ty).unwrap_or(key_ty);
        // An inline choice of key types, `* (int / tstr) => any`, is an enum
        // of its own (`<rule>-key`), as a named `label = int / tstr` would be,
        // so every backend holds each alternative.
        let key_ty =
            if key_ty.choices.len() > 1 && key_ty.choices.iter().all(|c| c.node.ops.is_empty()) {
                let mut ename: SmolStr = format!("{name}-key").into();
                while self.output.contains_key(&ename) || self.known_rules.contains(&ename) {
                    ename = format!("{ename}-type").into();
                }
                let mut variants = Vec::new();
                for (i, choice) in key_ty.choices.iter().enumerate() {
                    let (var_name, ty, constraints) =
                        self.classify_enum_variant(&choice.node.base.node, i, &ename)?;
                    variants.push(EnumVariant {
                        name: var_name,
                        ty,
                        constraints,
                    });
                }
                self.known_rules.insert(ename.clone());
                self.output.insert(
                    ename.clone(),
                    TypeDef::Enum(EnumDef {
                        name: ename.clone(),
                        variants,
                        tagged: None,
                        doc: None,
                        deprecated: false,
                    }),
                );
                TypeRef::Named(ename)
            } else {
                let (key_ty, key_cs) = self.lower_type_to_ref(key_ty, name)?;
                self.constrained_alias(name, "key", key_ty, key_cs)
            };
        let (val_ty, val_cs) = self.lower_field_type(val_ty, name, "value")?;
        let val_ty = self.constrained_alias(name, "value", val_ty, val_cs);
        Ok((key_ty, val_ty, occurrence))
    }

    /// A map key or value type with control operators (`{ * tstr => uint .le 9 }`)
    /// becomes a named alias (`<rule>-value`) that carries them, since a
    /// [`MapDef`] holds bare types.
    fn constrained_alias(
        &mut self,
        rule: &str,
        part: &str,
        ty: TypeRef,
        constraints: Vec<Constraint>,
    ) -> TypeRef {
        if constraints.is_empty() {
            return ty;
        }
        let mut name: SmolStr = format!("{rule}-{part}").into();
        while self.output.contains_key(&name) || self.known_rules.contains(&name) {
            name = format!("{name}-type").into();
        }
        self.known_rules.insert(name.clone());
        self.output.insert(
            name.clone(),
            TypeDef::Alias(AliasDef {
                name: name.clone(),
                ty,
                constraints,
                tagged: None,
                doc: None,
                deprecated: false,
            }),
        );
        TypeRef::Named(name)
    }

    fn lower_group_as_struct(
        &mut self,
        name: &str,
        choices: &[GroupChoice],
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        // Used as a type, a group rule is the map holding its members, which
        // can include computed keys (`Extensible = (* text => any)`).
        self.lower_map_as_struct(name, choices, meta)
    }

    fn lower_member_entry(
        &mut self,
        entry: &Spanned<cddlc_parser::MemberEntry>,
        rule_name: &str,
    ) -> Result<FieldDef, IrError> {
        // A key that names a rule (`? base-name => tstr`, `base-name = -2`):
        // an integer label is named after the rule (dgtlrift/cddlc#367).
        let key_rule = key_rule_name(&entry.node);
        let entry = &self.literal_key(entry);
        let me = &entry.node;

        // Occurrence
        let occurrence = self.lower_occurrence(
            me.occurrence.as_ref().map(|o| &o.node),
            rule_name,
            &PragmaMeta::from_pragmas(&me.pragmas),
        );

        match &me.kind {
            // In a group or record, a computed key can't be a named member.
            MemberKind::KeyValue { key, .. }
                if matches!(key.node, cddlc_parser::MemberKey::Type(_)) =>
            {
                Err(IrError::Unsupported {
                    rule: rule_name.into(),
                    reason: "a member with a computed key outside a map".into(),
                })
            }
            MemberKind::KeyValue { key, value, .. } => {
                let field_name: SmolStr = match &key.node {
                    cddlc_parser::MemberKey::Value(Value::Uint(_) | Value::Int(_))
                        if key_rule.is_some() =>
                    {
                        key_rule.clone().unwrap_or_default()
                    }
                    cddlc_parser::MemberKey::Bareword(id) => id.0.clone(),
                    cddlc_parser::MemberKey::Value(Value::Text(s)) => s.as_str().into(),
                    cddlc_parser::MemberKey::Value(Value::Uint(n)) => format!("field_{n}").into(),
                    // `field_minus1` for `-1`: `field_-1` would read as `field_1`
                    // once the `-` is dropped (dgtlrift/cddlc#176).
                    cddlc_parser::MemberKey::Value(Value::Int(n)) if *n < 0 => {
                        format!("field_minus{}", n.unsigned_abs()).into()
                    }
                    cddlc_parser::MemberKey::Value(Value::Int(n)) => format!("field_{n}").into(),
                    _ => "unknown_key".into(),
                };

                let field_key = match &key.node {
                    cddlc_parser::MemberKey::Bareword(id) => FieldKey::Text(id.0.clone()),
                    cddlc_parser::MemberKey::Value(Value::Text(s)) => {
                        FieldKey::Text(s.as_str().into())
                    }
                    cddlc_parser::MemberKey::Value(Value::Uint(n)) => FieldKey::Uint(*n),
                    cddlc_parser::MemberKey::Value(Value::Int(n)) => FieldKey::Int(*n),
                    _ => FieldKey::Text(field_name.clone()),
                };

                let (ty, constraints) =
                    self.lower_field_type(&value.node, rule_name, &field_name)?;
                if let Some(s) = &me.source {
                    self.sources
                        .fields
                        .insert((rule_name.into(), field_name.clone()), s.into());
                    // A type made from this inline field is where the field is.
                    if let TypeRef::Named(n) = &ty {
                        if !self.sources.types.contains_key(n)
                            && n.starts_with(&format!("{rule_name}-{field_name}"))
                        {
                            self.sources.types.insert(n.clone(), s.into());
                        }
                    }
                }

                Ok(FieldDef {
                    name: field_name,
                    key: field_key,
                    ty,
                    occurrence,
                    constraints,
                    default: None,
                    doc: me.doc.clone(),
                    deprecated: false,
                })
            }

            MemberKind::Type(ty) => {
                // Bare type embedded in group — used for group references
                let (tr, constraints) = self.lower_type_to_ref(&ty.node, rule_name)?;
                let field_name: SmolStr = match &tr {
                    TypeRef::Named(n) => n.clone(),
                    TypeRef::Primitive(p) => format!("{p:?}").to_lowercase().into(),
                    _ => "value".into(),
                };
                if let Some(s) = &me.source {
                    self.sources
                        .fields
                        .insert((rule_name.into(), field_name.clone()), s.into());
                }
                Ok(FieldDef {
                    name: field_name,
                    key: FieldKey::Text("value".into()),
                    ty: tr,
                    occurrence,
                    constraints,
                    default: None,
                    doc: me.doc.clone(),
                    deprecated: false,
                })
            }
        }
    }

    // ── Array type ────────────────────────────────────────────────────────────

    fn lower_array_type(
        &mut self,
        name: &str,
        choices: &[GroupChoice],
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        let expanded = self.expand_groups(name, choices, true)?;
        if expanded.len() > 1 {
            return self.lower_alternatives(name, &expanded, meta, true);
        }
        let choices = expanded.as_slice();
        // Detect homogeneous array: single entry with occurrence
        let entries: Vec<_> = choices.iter().flat_map(|gc| gc.entries.iter()).collect();

        if entries.len() == 1 {
            let entry = &entries[0].node;
            let occ = self.lower_occurrence(
                entry.occurrence.as_ref().map(|o| &o.node),
                name,
                &PragmaMeta::from_pragmas_with_capacity(
                    &entry.pragmas,
                    meta.capacity,
                    meta.str_capacity,
                ),
            );

            if occ.is_repeated() {
                if let Some(mut members) = self.repeated_group(name, entry)? {
                    if members.len() > 1 {
                        return self.lower_flat_array(name, members, occ, meta);
                    }
                    // `[* (a: uint)]` is `[* uint]`.
                    let mut only = members.remove(0);
                    only.node.occurrence = entry.occurrence.clone();
                    return self.lower_array_type(
                        name,
                        &[GroupChoice {
                            entries: vec![only],
                        }],
                        meta,
                    );
                }
            }

            let ty = match &entry.kind {
                MemberKind::Type(t) => {
                    let (tr, _) = self.lower_type_to_ref(&t.node, name)?;
                    tr
                }
                MemberKind::KeyValue { value, .. } => {
                    let (tr, _) = self.lower_type_to_ref(&value.node, name)?;
                    tr
                }
            };

            return Ok(TypeDef::Array(ArrayDef {
                name: name.into(),
                element: ty,
                occurrence: occ,
                flat: false,
                tagged: meta.tag,
                doc: meta.doc.clone(),
                deprecated: meta.deprecated,
            }));
        }

        // Multi-entry array → a record: a struct encoded as an array
        // (RFC 8610 §3.4), its members positional.
        let mut def = self.lower_struct(name, choices, meta, false)?;
        if let TypeDef::Struct(st) = &mut def {
            st.encoding = StructEncoding::Array;
            // A member without a key (`[uint, tstr]`) is named after its type
            // when that is a rule, else by position; names stay unique.
            let mut seen = std::collections::HashSet::new();
            for (i, (f, e)) in st.fields.iter_mut().zip(&entries).enumerate() {
                if let MemberKind::Type(_) = &e.node.kind {
                    let named = match &f.ty {
                        TypeRef::Named(n) if !n.starts_with(&format!("{name}-")) => Some(n.clone()),
                        _ => None,
                    };
                    f.name = named.unwrap_or_else(|| format!("item{i}").into());
                }
                if !seen.insert(f.name.clone()) {
                    f.name = format!("{}{i}", f.name).into();
                    seen.insert(f.name.clone());
                }
                f.key = FieldKey::Text(f.name.clone());
            }
            // The array's length says which members it holds: an array of
            // n items holds the first n - required optional members, in order
            // (COSE's `Sig_structure` and `Countersign_structure`,
            // dgtlrift/cddlc#134). One repeated member, with every other one
            // required, holds the items that are left (RFC 9171's `bundle =
            // [primary-block, * extension-block, payload-block]`). With more
            // than one, or an optional member beside it (RFC 8990's
            // `[MESSAGE_TYPE, session-id, ? initiator, * grasp-option]`), the
            // length doesn't say which items are whose, and they're matched
            // by type (`record_match`).
        }
        Ok(def)
    }

    /// The members of a group repeated in an array (`[* (a: uint, b: tstr)]`,
    /// `[+ pair]` for a group rule `pair`); `None` for anything else.
    fn repeated_group(
        &self,
        rule: &str,
        entry: &cddlc_parser::MemberEntry,
    ) -> Result<Option<Vec<Spanned<cddlc_parser::MemberEntry>>>, IrError> {
        let MemberKind::Type(ty) = &entry.kind else {
            return Ok(None);
        };
        let alts = match single_type2(&ty.node) {
            Some(Type2::Group(g)) => strip_parens(&g.node)
                .choices
                .iter()
                .map(|c| c.entries.clone())
                .collect(),
            Some(Type2::Typename { name, args }) if args.is_empty() => {
                match self.group_alternatives(name.node.as_str()) {
                    Some(g) => g,
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        let alts = self.expand_groups(
            rule,
            &alts
                .into_iter()
                .map(|entries| GroupChoice { entries })
                .collect::<Vec<_>>(),
            true,
        )?;
        let [only] = alts.as_slice() else {
            return Err(IrError::Unsupported {
                rule: rule.into(),
                reason: "a repeated group with choices (`[* (a: uint // b: tstr)]`)".into(),
            });
        };
        if only.entries.is_empty() {
            return Ok(None);
        }
        if only.entries.iter().any(|e| e.node.occurrence.is_some()) {
            return Err(IrError::Unsupported {
                rule: rule.into(),
                reason: "a repeated group whose members are optional or repeated \
                         (`[* (a: uint, ? b: tstr)]`); each repetition must have the same members"
                    .into(),
            });
        }
        Ok(Some(only.entries.clone()))
    }

    /// An array of a repeated group: an array of `<rule>-entry` records whose
    /// members sit inline (dgtlrift/cddlc#90).
    fn lower_flat_array(
        &mut self,
        name: &str,
        members: Vec<Spanned<cddlc_parser::MemberEntry>>,
        occ: Occurrence,
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        let mut entry: SmolStr = format!("{name}-entry").into();
        while self.output.contains_key(&entry) || self.known_rules.contains(&entry) {
            entry = format!("{entry}-type").into();
        }
        self.known_rules.insert(entry.clone());
        let def = self.lower_array_type(
            &entry,
            &[GroupChoice { entries: members }],
            &PragmaMeta::default(),
        )?;
        if !matches!(&def, TypeDef::Struct(s) if s.encoding == StructEncoding::Array) {
            return Err(IrError::Unsupported {
                rule: name.into(),
                reason: "a repeated group that is not a list of members".into(),
            });
        }
        self.output.insert(entry.clone(), def);
        Ok(TypeDef::Array(ArrayDef {
            name: name.into(),
            element: TypeRef::Named(entry),
            occurrence: occ,
            flat: true,
            tagged: meta.tag,
            doc: meta.doc.clone(),
            deprecated: meta.deprecated,
        }))
    }

    // ── Tagged type ───────────────────────────────────────────────────────────

    fn lower_tagged_type(
        &mut self,
        name: &str,
        ty: &cddlc_parser::Type,
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        // Recurse — the tag is already in meta
        self.lower_type_rule(name, ty, meta)
    }

    // ── Alias ─────────────────────────────────────────────────────────────────

    fn lower_alias(
        &mut self,
        name: &str,
        ref_name: &str,
        t1: &Type1,
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        let tr = self.resolve_typeref(ref_name, name)?;

        // Gather constraints from control operators
        let mut constraints: Vec<Constraint> = Vec::new();
        // The prelude's `nint` is `#1`, a negative integer.
        if ref_name == "nint" {
            constraints.extend(major_type(1, None).1);
        }
        for op in &t1.ops {
            let cs = self.lower_op(op, &t1.base.node, name, meta.regex_hook.as_deref(), 0)?;
            constraints.extend(cs);
        }

        Ok(TypeDef::Alias(AliasDef {
            name: name.into(),
            ty: tr,
            constraints,
            tagged: meta.tag,
            doc: meta.doc.clone(),
            deprecated: meta.deprecated,
        }))
    }

    // ── Generic instantiation ─────────────────────────────────────────────────

    fn lower_generic_instance(
        &mut self,
        instance_name: &str,
        generic_name: &str,
        args: &[Spanned<Type>],
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        let (params, template_rule) = self
            .generics
            .get(generic_name)
            .map(|(p, r)| (p.clone(), *r))
            .ok_or_else(|| {
                if self.known_rules.contains(generic_name) {
                    IrError::NotGeneric {
                        name: generic_name.to_owned(),
                    }
                } else {
                    IrError::UndefinedType {
                        name: generic_name.to_owned(),
                        in_rule: instance_name.to_owned(),
                    }
                }
            })?;

        if params.len() != args.len() {
            return Err(IrError::GenericArgCount {
                name: generic_name.to_owned(),
                expected: params.len(),
                got: args.len(),
            });
        }

        // Build substitution map: param name → concrete TypeRef
        let mut subst: HashMap<SmolStr, TypeRef> = HashMap::new();
        let saved = self.literal_args.clone();
        for (param, arg) in params.iter().zip(args.iter()) {
            let tr = self.lower_type_single(&arg.node, instance_name)?;
            subst.insert(param.clone(), tr);
            // A literal argument stays that literal (`g<1>`), not its type.
            match arg.node.choices.as_slice() {
                [c] if c.node.ops.is_empty() => match &c.node.base.node {
                    Type2::Value(v) => {
                        self.literal_args.insert(param.clone(), v.clone());
                    }
                    _ => {
                        self.literal_args.remove(param);
                    }
                },
                _ => {
                    self.literal_args.remove(param);
                }
            }
        }

        // Substitute into the template rule and lower it under the instance name
        let lowered = self.lower_rule_with_subst(instance_name, template_rule, &subst, meta);
        self.literal_args = saved;
        lowered
    }

    fn lower_rule_with_subst(
        &mut self,
        name: &str,
        rule: &Rule,
        subst: &HashMap<SmolStr, TypeRef>,
        meta: &PragmaMeta,
    ) -> Result<TypeDef, IrError> {
        match &rule.kind {
            RuleKind::Type { ty, .. } => {
                let substituted = self.substitute_type(&ty.node, subst);
                self.lower_type_rule(name, &substituted, meta)
            }
            // `emb<I> = (bstr .cbor I) / #6.24(bstr .cbor I)` is a parenthesized
            // type, not a group, as for a rule that isn't generic (RFC 9171's
            // `embedded-cbor`): it was a map with a `value` member.
            RuleKind::Group { group, .. }
                if matches!(group.node.choices.as_slice(), [gc] if matches!(gc.entries.as_slice(), [e]
                    if e.node.occurrence.is_none() && matches!(e.node.kind, MemberKind::Type(_)))) =>
            {
                let MemberKind::Type(ty) = &group.node.choices[0].entries[0].node.kind else {
                    unreachable!()
                };
                let substituted = self.substitute_type(&ty.node, subst);
                self.lower_type_rule(name, &substituted, meta)
            }
            RuleKind::Group { group, .. } => {
                // For group rules with substitution, lower as struct
                // (substitution in group entries is handled field by field)
                let fields: Result<Vec<FieldDef>, _> = group
                    .node
                    .choices
                    .iter()
                    .flat_map(|gc| gc.entries.iter())
                    .map(|e| self.lower_member_entry_with_subst(e, name, subst))
                    .collect();

                Ok(TypeDef::Struct(StructDef {
                    name: name.into(),
                    fields: fields?,
                    encoding: StructEncoding::Map,
                    rest: None,
                    more_rests: Vec::new(),
                    tagged: meta.tag,
                    dcbor: false,
                    doc: meta.doc.clone(),
                    deprecated: meta.deprecated,
                }))
            }
        }
    }

    fn lower_member_entry_with_subst(
        &mut self,
        entry: &Spanned<cddlc_parser::MemberEntry>,
        rule_name: &str,
        subst: &HashMap<SmolStr, TypeRef>,
    ) -> Result<FieldDef, IrError> {
        let me = &entry.node;
        // As in lower_member_entry, but not for a generic parameter.
        let key_rule = key_rule_name(me).filter(|r| !subst.contains_key(r));
        let occurrence = self.lower_occurrence(
            me.occurrence.as_ref().map(|o| &o.node),
            rule_name,
            &PragmaMeta::default(),
        );

        match &me.kind {
            MemberKind::KeyValue { key, value, .. }
                if matches!(key.node, cddlc_parser::MemberKey::Type(_)) =>
            {
                // A key computed from the parameters (`(BASE .plus 1) => int`,
                // RFC 9165 Figure 1): one literal once they're substituted.
                let cddlc_parser::MemberKey::Type(k) = &key.node else {
                    unreachable!()
                };
                let field_key = match self.const_value(&self.substitute_type(k, subst), 0) {
                    Some(LiteralValue::Uint(n)) => FieldKey::Uint(n),
                    Some(LiteralValue::Int(n)) => FieldKey::Int(n),
                    Some(LiteralValue::Text(t)) => FieldKey::Text(t.as_str().into()),
                    _ => {
                        return Err(IrError::Unsupported {
                            rule: rule_name.into(),
                            reason: "a member with a computed key in a generic group that \
                                     isn't one integer or text value"
                                .into(),
                        })
                    }
                };
                let field_name: SmolStr = match &field_key {
                    FieldKey::Uint(_) | FieldKey::Int(_) if key_rule.is_some() => {
                        key_rule.clone().unwrap_or_default()
                    }
                    FieldKey::Text(t) => t.clone(),
                    FieldKey::Uint(n) => format!("key_{n}").into(),
                    FieldKey::Int(n) => format!("key_neg{}", n.unsigned_abs()).into(),
                    #[allow(unreachable_patterns)]
                    _ => "field".into(),
                };
                let subst_type = self.substitute_type(&value.node, subst);
                let (ty, constraints) =
                    self.lower_field_type(&subst_type, rule_name, &field_name)?;
                Ok(FieldDef {
                    name: field_name,
                    key: field_key,
                    ty,
                    occurrence,
                    constraints,
                    default: None,
                    doc: None,
                    deprecated: false,
                })
            }
            MemberKind::KeyValue { key, value, .. } => {
                let field_name: SmolStr = match &key.node {
                    cddlc_parser::MemberKey::Value(Value::Uint(_) | Value::Int(_))
                        if key_rule.is_some() =>
                    {
                        key_rule.clone().unwrap_or_default()
                    }
                    cddlc_parser::MemberKey::Bareword(id) => id.0.clone(),
                    cddlc_parser::MemberKey::Value(Value::Text(s)) => s.as_str().into(),
                    _ => "field".into(),
                };
                let field_key = match &key.node {
                    cddlc_parser::MemberKey::Bareword(id) => FieldKey::Text(id.0.clone()),
                    cddlc_parser::MemberKey::Value(Value::Text(s)) => {
                        FieldKey::Text(s.as_str().into())
                    }
                    cddlc_parser::MemberKey::Value(Value::Uint(n)) => FieldKey::Uint(*n),
                    cddlc_parser::MemberKey::Value(Value::Int(n)) => FieldKey::Int(*n),
                    _ => FieldKey::Text(field_name.clone()),
                };

                // Substitute type parameters
                let subst_type = self.substitute_type(&value.node, subst);
                let (ty, constraints) =
                    self.lower_field_type(&subst_type, rule_name, &field_name)?;

                Ok(FieldDef {
                    name: field_name,
                    key: field_key,
                    ty,
                    occurrence,
                    constraints,
                    default: None,
                    doc: None,
                    deprecated: false,
                })
            }
            MemberKind::Type(ty_node) => {
                let subst_type = self.substitute_type(&ty_node.node, subst);
                let (tr, constraints) = self.lower_type_to_ref(&subst_type, rule_name)?;
                let field_name: SmolStr = match &tr {
                    TypeRef::Named(n) => n.clone(),
                    _ => "value".into(),
                };
                Ok(FieldDef {
                    name: field_name.clone(),
                    key: FieldKey::Text(field_name),
                    ty: tr,
                    occurrence,
                    constraints,
                    default: None,
                    doc: None,
                    deprecated: false,
                })
            }
        }
    }

    // ── Type substitution (for generics) ──────────────────────────────────────

    fn substitute_type(&self, ty: &Type, subst: &HashMap<SmolStr, TypeRef>) -> Type {
        Type {
            choices: ty
                .choices
                .iter()
                .map(|c| {
                    Spanned::new(
                        cddlc_parser::Type1 {
                            base: self.substitute_type2(&c.node.base, subst),
                            ops: c.node.ops.clone(),
                        },
                        c.span,
                    )
                })
                .collect(),
        }
    }

    fn substitute_type2(
        &self,
        t2: &Spanned<Type2>,
        subst: &HashMap<SmolStr, TypeRef>,
    ) -> Spanned<Type2> {
        match &t2.node {
            // Direct type parameter reference — substitute it
            Type2::Typename { name, args } if args.is_empty() => {
                if subst.contains_key(name.node.as_str()) {
                    if let Some(v) = self.literal_args.get(name.node.as_str()) {
                        return Spanned::new(Type2::Value(v.clone()), t2.span);
                    }
                }
                if let Some(replacement) = subst.get(name.node.as_str()) {
                    if let TypeRef::Primitive(p) = replacement {
                        let new_name = primitive_to_prelude_name(p);
                        return Spanned::new(
                            Type2::Typename {
                                name: Spanned::new(cddlc_parser::Ident::new(new_name), name.span),
                                args: vec![],
                            },
                            t2.span,
                        );
                    }
                    if let TypeRef::Named(n) = replacement {
                        return Spanned::new(
                            Type2::Typename {
                                name: Spanned::new(cddlc_parser::Ident::new(n.as_str()), name.span),
                                args: vec![],
                            },
                            t2.span,
                        );
                    }
                }
                t2.clone()
            }

            // Recurse into map/array/group — substitute through member entries
            Type2::Map(group) => {
                let new_group = self.substitute_group(&group.node, subst);
                Spanned::new(Type2::Map(Spanned::new(new_group, group.span)), t2.span)
            }
            Type2::Array(group) => {
                let new_group = self.substitute_group(&group.node, subst);
                Spanned::new(Type2::Array(Spanned::new(new_group, group.span)), t2.span)
            }
            Type2::Group(group) => {
                let new_group = self.substitute_group(&group.node, subst);
                Spanned::new(Type2::Group(Spanned::new(new_group, group.span)), t2.span)
            }
            // Into a tag's content and number, and a simple value's number.
            Type2::Tagged { tag, inner } => Spanned::new(
                Type2::Tagged {
                    tag: *tag,
                    inner: Box::new(Spanned::new(
                        self.substitute_type(&inner.node, subst),
                        inner.span,
                    )),
                },
                t2.span,
            ),
            Type2::TaggedBy { tag, inner } => Spanned::new(
                Type2::TaggedBy {
                    tag: Box::new(Spanned::new(
                        self.substitute_type(&tag.node, subst),
                        tag.span,
                    )),
                    inner: Box::new(Spanned::new(
                        self.substitute_type(&inner.node, subst),
                        inner.span,
                    )),
                },
                t2.span,
            ),
            Type2::SimpleBy(arg) => Spanned::new(
                Type2::SimpleBy(Box::new(Spanned::new(
                    self.substitute_type(&arg.node, subst),
                    arg.span,
                ))),
                t2.span,
            ),

            _ => t2.clone(),
        }
    }

    fn substitute_group(
        &self,
        group: &cddlc_parser::GroupEntry,
        subst: &HashMap<SmolStr, TypeRef>,
    ) -> cddlc_parser::GroupEntry {
        use cddlc_parser::{GroupChoice, GroupEntry, MemberEntry, MemberKind};

        let choices = group
            .choices
            .iter()
            .map(|gc| {
                let entries = gc
                    .entries
                    .iter()
                    .map(|e| {
                        let me = &e.node;
                        let new_kind = match &me.kind {
                            MemberKind::KeyValue { key, value, cut } => {
                                let new_value = Spanned::new(
                                    self.substitute_type(&value.node, subst),
                                    value.span,
                                );
                                // A computed key (`(BASE .plus 1) => int`, RFC 9165).
                                let key = match &key.node {
                                    cddlc_parser::MemberKey::Type(t) => Spanned::new(
                                        cddlc_parser::MemberKey::Type(
                                            self.substitute_type(t, subst),
                                        ),
                                        key.span,
                                    ),
                                    _ => key.clone(),
                                };
                                MemberKind::KeyValue {
                                    key,
                                    value: new_value,
                                    cut: *cut,
                                }
                            }
                            MemberKind::Type(ty) => MemberKind::Type(Spanned::new(
                                self.substitute_type(&ty.node, subst),
                                ty.span,
                            )),
                        };
                        Spanned::new(
                            MemberEntry {
                                kind: new_kind,
                                occurrence: me.occurrence.clone(),
                                pragmas: me.pragmas.clone(),
                                doc: me.doc.clone(),
                                source: me.source.clone(),
                            },
                            e.span,
                        )
                    })
                    .collect();
                GroupChoice { entries }
            })
            .collect();
        GroupEntry { choices }
    }

    // ── Extend rules ──────────────────────────────────────────────────────────

    fn lower_type_extend(&mut self, name: &str, ty: &Type) -> Result<(), IrError> {
        // `/=` extension: add new variants to an existing enum
        let new_variants = ty
            .choices
            .iter()
            .enumerate()
            .map(|(i, c)| self.classify_enum_variant(&c.node.base.node, i, name))
            .collect::<Result<Vec<_>, _>>()?;

        match self.output.get_mut(name) {
            Some(TypeDef::Enum(e)) => {
                for (vname, vty, vcs) in new_variants {
                    e.variants.push(EnumVariant {
                        name: vname,
                        ty: vty,
                        constraints: vcs,
                    });
                }
                Ok(())
            }
            Some(_) => Err(IrError::IncompatibleExtension {
                name: name.to_owned(),
                reason: "/= extension requires the base rule to be a type choice".into(),
            }),
            None => {
                // Base rule not yet defined — create it as an enum
                let variants = new_variants
                    .into_iter()
                    .map(|(n, t, cs)| EnumVariant {
                        name: n,
                        ty: t,
                        constraints: cs,
                    })
                    .collect();
                self.output.insert(
                    name.into(),
                    TypeDef::Enum(EnumDef {
                        name: name.into(),
                        variants,
                        tagged: None,
                        doc: None,
                        deprecated: false,
                    }),
                );
                Ok(())
            }
        }
    }

    fn lower_group_extend(&mut self, name: &str, choices: &[GroupChoice]) -> Result<(), IrError> {
        let expanded = self.expand_groups(name, choices, false)?;
        if expanded.len() > 1 {
            return Err(IrError::Unsupported {
                rule: name.into(),
                reason: "a `//=` extension with a choice between groups".into(),
            });
        }
        let choices = expanded.as_slice();
        // `//=` extension: add new fields to an existing struct
        let new_fields: Vec<FieldDef> = choices
            .iter()
            .flat_map(|gc| gc.entries.iter())
            .map(|e| self.lower_member_entry(e, name))
            .collect::<Result<Vec<_>, _>>()?;

        match self.output.get_mut(name) {
            Some(TypeDef::Struct(s)) => {
                s.fields.extend(new_fields);
                Ok(())
            }
            Some(_) => Err(IrError::IncompatibleExtension {
                name: name.to_owned(),
                reason: "//= extension requires the base rule to be a map/struct".into(),
            }),
            None => {
                self.output.insert(
                    name.into(),
                    TypeDef::Struct(StructDef {
                        name: name.into(),
                        fields: new_fields,
                        encoding: StructEncoding::Map,
                        rest: None,
                        more_rests: Vec::new(),
                        tagged: None,
                        dcbor: false,
                        doc: None,
                        deprecated: false,
                    }),
                );
                Ok(())
            }
        }
    }

    // ── Type reference resolution ─────────────────────────────────────────────

    /// Resolve a type name to a TypeRef.
    fn resolve_typeref(&self, name: &str, in_rule: &str) -> Result<TypeRef, IrError> {
        // `nint` is `#1`, a negative integer (RFC 8610 Appendix D).
        if name == "nint" {
            return Ok(major_type(1, None).0);
        }
        if let Some(p) = Primitive::from_prelude(name) {
            return Ok(TypeRef::Primitive(p));
        }
        if let Some(tr) = crate::prelude::prelude_typeref(name) {
            return Ok(tr);
        }
        if is_prelude(name) {
            return Ok(TypeRef::Primitive(Primitive::Any));
        }
        if self.known_rules.contains(name) {
            return Ok(TypeRef::Named(name.into()));
        }
        Err(IrError::UndefinedType {
            name: name.to_owned(),
            in_rule: in_rule.to_owned(),
        })
    }

    /// Lower a struct field's value type. An inline choice made only of literals
    /// (`reason: "until" / "stopped"`) becomes a synthesized named enum
    /// (`<rule>-<field>`), so the allowed values survive lowering instead of
    /// collapsing into `TypeRef::Choice` of bare primitives.
    fn lower_field_type(
        &mut self,
        ty: &Type,
        rule_name: &str,
        field_name: &str,
    ) -> Result<(TypeRef, Vec<Constraint>), IrError> {
        // A parenthesized type (`kind: ("a" / "b")`) is the type inside it
        // (RFC 8610 §3.1); the parser reads `( ... )` as an inline group.
        if let Some(inner) = paren_type(ty) {
            return self.lower_field_type(inner, rule_name, field_name);
        }
        // So is one with a `.default` (webdriver-bidi's `("none" / "open" /
        // "all") .default "none"`), whose literals stay an enum; the default
        // isn't kept, as it wasn't when `( ... )` lowered as `any`.
        if let [only] = ty.choices.as_slice() {
            if let Type2::Group(g) = &only.node.base.node {
                if !only.node.ops.is_empty() && only.node.ops.iter().all(is_default_op) {
                    if let Some(inner) = paren_type_of(&g.node) {
                        return self.lower_field_type(inner, rule_name, field_name);
                    }
                }
            }
        }
        // An inline array or map (`names: [* tstr]`, `pos: { x: int, y: int }`) becomes a
        // synthesized named type (`<rule>-<field>`), lowered as a rule of that shape would
        // be. Lowered through `lower_type_to_ref` it would be `Primitive::Any`, which the
        // backends emit as bytes (dgtlrift/cddlc#6).
        let inline = match ty.choices.as_slice() {
            [only] if only.node.ops.is_empty() => match &only.node.base.node {
                Type2::Array(group) => Some((true, group)),
                Type2::Map(group) => Some((false, group)),
                _ => None,
            },
            _ => None,
        };
        // A member's enumeration (`c: &colors`) is named for the member.
        if let [only] = ty.choices.as_slice() {
            if only.node.ops.is_empty()
                && matches!(
                    only.node.base.node,
                    Type2::EnumTypename { .. } | Type2::EnumGroup(_)
                )
            {
                let tr = self
                    .enumeration_type(&format!("{rule_name}-{field_name}"), &only.node.base.node)?;
                return Ok((tr, vec![]));
            }
        }
        if let Some((is_array, group)) = inline {
            // `{ g }` for a group rule `g`: one type, shared by every use.
            let only_group = match group.node.choices.as_slice() {
                [gc] => match gc.entries.as_slice() {
                    [e] if e.node.occurrence.is_none() => match &e.node.kind {
                        MemberKind::Type(t) => match single_type2(&t.node) {
                            Some(Type2::Typename { name, args })
                                if args.is_empty()
                                    && self.group_alternatives(name.node.as_str()).is_some() =>
                            {
                                Some(SmolStr::from(name.node.as_str()))
                            }
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            };
            if let Some(g) = &only_group {
                if let Some(done) = self.inline_groups.get(&(is_array, g.clone())) {
                    return Ok((TypeRef::Named(done.clone()), vec![]));
                }
            }
            let mut name: SmolStr = format!("{rule_name}-{field_name}").into();
            while self.output.contains_key(&name) || self.known_rules.contains(&name) {
                name = format!("{name}-type").into();
            }
            self.known_rules.insert(name.clone());
            if let Some(g) = only_group {
                self.inline_groups.insert((is_array, g), name.clone());
            }
            let meta = PragmaMeta::default();
            let def = if is_array {
                self.lower_array_type(&name, &group.node.choices, &meta)?
            } else {
                self.lower_map_as_struct(&name, &group.node.choices, &meta)?
            };
            self.output.insert(name.clone(), def);
            return Ok((TypeRef::Named(name), vec![]));
        }
        // A `.default` on an alternative (RFC 8727's `"site-uri" / "ext-value"
        // .default "ipv6-addr"`, which binds to the last) leaves it a literal:
        // the default isn't kept, as it wasn't when the choice lowered as
        // `tstr`s, which lost the literals too (dgtlrift/cddlc#437).
        let all_literals = ty.choices.len() > 1
            && ty.choices.iter().all(|c| {
                c.node.ops.iter().all(is_default_op)
                    && matches!(
                        c.node.base.node,
                        Type2::Value(Value::Text(_) | Value::Uint(_) | Value::Int(_))
                    )
            });
        if !all_literals {
            return self.lower_type_to_ref(ty, rule_name);
        }
        let mut name: SmolStr = format!("{rule_name}-{field_name}").into();
        while self.output.contains_key(&name) || self.known_rules.contains(&name) {
            name = format!("{name}-choice").into();
        }
        let mut variants = Vec::new();
        for (i, choice) in ty.choices.iter().enumerate() {
            let (var_name, type_ref, constraints) =
                self.classify_enum_variant(&choice.node.base.node, i, &name)?;
            variants.push(EnumVariant {
                name: var_name,
                ty: type_ref,
                constraints,
            });
        }
        self.known_rules.insert(name.clone());
        self.output.insert(
            name.clone(),
            TypeDef::Enum(EnumDef {
                name: name.clone(),
                variants,
                tagged: None,
                doc: None,
                deprecated: false,
            }),
        );
        Ok((TypeRef::Named(name), vec![]))
    }

    /// Lower a full `Type` expression to a single TypeRef + constraints.
    fn lower_type_to_ref(
        &mut self,
        ty: &Type,
        rule_name: &str,
    ) -> Result<(TypeRef, Vec<Constraint>), IrError> {
        let simplified = self.without_parens(ty, rule_name, false)?;
        let ty = &simplified;
        if ty.choices.len() > 1 {
            // Inline choice — produce TypeRef::Choice
            let refs: Vec<TypeRef> = ty
                .choices
                .iter()
                .map(|c| self.lower_type2_ref(&c.node.base.node, rule_name))
                .collect::<Result<Vec<TypeRef>, IrError>>()?;
            return Ok((TypeRef::Choice(refs), vec![]));
        }

        let t1 = &ty.choices[0].node;
        let tr = self.lower_type2_ref(&t1.base.node, rule_name)?;

        let mut constraints = Vec::new();
        // A bare literal (`cat: "kernel"`, `version: 1`) only admits that value;
        // keep it as an `.eq` constraint so backends and the validator can enforce it.
        if let Type2::Value(v) = &t1.base.node {
            if t1.ops.is_empty() {
                constraints.push(Constraint::Eq(lower_value(v)));
            }
        }
        // A major type's constraints (`#1` is a negative integer).
        if let Type2::MajorType(mt, ai) = &t1.base.node {
            constraints.extend(major_type(*mt, *ai).1);
        }
        // A simple value given as a type (`#7.<...>`).
        if let Type2::SimpleBy(arg) = &t1.base.node {
            constraints.extend(self.simple_by(&arg.node, rule_name).1);
        }
        // A tag whose number is a type of several numbers: checked by validate.
        if let Type2::TaggedBy { tag, inner } = &t1.base.node {
            if self.tag_number(&tag.node, 0).is_none() {
                constraints.extend(self.tag_numbers_constraint(
                    &tag.node,
                    &inner.node,
                    rule_name,
                )?);
            }
        }
        // The prelude's `nint` is `#1`.
        if matches!(&t1.base.node, Type2::Typename { name, args } if args.is_empty() && name.node.as_str() == "nint")
        {
            constraints.extend(major_type(1, None).1);
        }
        // So are the prelude's `true` and `false` (dgtlrift/cddlc#15).
        if let Some(b) = bool_value_name(&t1.base.node) {
            if t1.ops.is_empty() {
                constraints.push(Constraint::Eq(LiteralValue::Bool(b)));
            }
        }
        for op in &t1.ops {
            let cs = self.lower_op(op, &t1.base.node, rule_name, None, 0)?;
            constraints.extend(cs);
        }

        Ok((tr, constraints))
    }

    fn lower_type2_ref(&mut self, t2: &Type2, rule_name: &str) -> Result<TypeRef, IrError> {
        match t2 {
            Type2::Typename { name, args } if args.is_empty() => {
                self.resolve_typeref(name.node.as_str(), rule_name)
            }
            Type2::Typename { name, args } => {
                // Generic application — instantiate inline
                let instance_name: SmolStr = format!(
                    "{}_{}",
                    name.node.as_str(),
                    args.iter()
                        .map(|a| type_to_name(&a.node))
                        .collect::<Vec<_>>()
                        .join("_")
                )
                .into();

                if !self.output.contains_key(&instance_name)
                    && !self.known_rules.contains(&instance_name)
                {
                    let meta = PragmaMeta::default();
                    let def = self.lower_generic_instance(
                        &instance_name,
                        name.node.as_str(),
                        args,
                        &meta,
                    )?;
                    self.output.insert(instance_name.clone(), def);
                    self.known_rules.insert(instance_name.clone());
                }
                Ok(TypeRef::Named(instance_name))
            }
            Type2::Value(v) => Ok(literal_to_typeref(&lower_value(v))),
            Type2::Tagged { tag, inner } => {
                let inner_tr = self.lower_type_single(&inner.node, rule_name)?;
                Ok(TypeRef::Tagged(CborTag(*tag), Box::new(inner_tr)))
            }
            Type2::TaggedBy { tag, inner } => match self.tag_number(&tag.node, 0) {
                Some(n) => {
                    let inner_tr = self.lower_type_single(&inner.node, rule_name)?;
                    Ok(TypeRef::Tagged(CborTag(n), Box::new(inner_tr)))
                }
                // Its constraint comes with the member's (lower_type_to_ref).
                None => Ok(TypeRef::Primitive(Primitive::Any)),
            },
            Type2::MajorType(mt, ai) => Ok(major_type(*mt, *ai).0),
            Type2::SimpleBy(arg) => Ok(self.simple_by(&arg.node, rule_name).0),
            Type2::Any => Ok(TypeRef::Primitive(Primitive::Any)),
            Type2::Unwrap(id) => match self.unwrap_tag(id.node.as_str(), rule_name)? {
                Some(content) => Ok(content),
                None => self.resolve_typeref(id.node.as_str(), rule_name),
            },
            // `( type )`: the type (`(uint .feature "x") => any`, RFC 9581;
            // dgtlrift/cddlc#435).
            Type2::Group(g) if paren_type_of(&g.node).is_some() => {
                let t = paren_type_of(&g.node).expect("checked").clone();
                self.lower_type_single(&t, rule_name)
            }
            // An inline map or array where a type goes (an array's items,
            // an alternative: RFC 8727's `[+ {iodef-SystemImpact =>
            // SystemImpact} / ...]`) is a type of its own, `<rule>-map` or
            // `<rule>-array`, as a member's is (dgtlrift/cddlc#437).
            Type2::Map(group) | Type2::Array(group) => {
                let is_array = matches!(t2, Type2::Array(_));
                // Once for each place it's written: a type may be lowered more
                // than once (its span tells the places apart).
                let key: SmolStr = format!("{rule_name}|{group:?}").into();
                if let Some(done) = self.inline_groups.get(&(is_array, key.clone())) {
                    return Ok(TypeRef::Named(done.clone()));
                }
                let base = format!("{rule_name}-{}", if is_array { "array" } else { "map" });
                let mut name: SmolStr = base.clone().into();
                let mut i = 2;
                while self.output.contains_key(&name) || self.known_rules.contains(&name) {
                    name = format!("{base}-{i}").into();
                    i += 1;
                }
                self.known_rules.insert(name.clone());
                let meta = PragmaMeta::default();
                let before = self.output.len();
                let def = if is_array {
                    self.lower_array_type(&name, &group.node.choices, &meta)
                } else {
                    self.lower_map_as_struct(&name, &group.node.choices, &meta)
                };
                // One it can't lower, or whose other entries' keys aren't
                // text or integers (RFC 9290's `* (uint/~uri) => {...}`), is
                // `any`, as every inline map or array here was before.
                let def = def.ok().filter(|d| match d {
                    TypeDef::Struct(st) => st
                        .rest
                        .iter()
                        .chain(&st.more_rests)
                        .all(|r| self.is_scalar_key(&r.key_ty, 0)),
                    _ => true,
                });
                let Some(def) = def else {
                    self.known_rules.remove(&name);
                    self.output.truncate(before);
                    return Ok(TypeRef::Primitive(Primitive::Any));
                };
                self.output.insert(name.clone(), def);
                self.inline_groups.insert((is_array, key), name.clone());
                Ok(TypeRef::Named(name))
            }
            Type2::Group(_) => Ok(TypeRef::Primitive(Primitive::Any)),
            // An enumeration (`&colors`): a type of its own, the choice of the
            // group's member values (dgtlrift/cddlc#85).
            Type2::EnumTypename { .. } | Type2::EnumGroup(_) => {
                self.enumeration_type(&format!("{rule_name}-enum"), t2)
            }
        }
    }

    fn lower_type_single(&mut self, ty: &Type, rule_name: &str) -> Result<TypeRef, IrError> {
        let (tr, _) = self.lower_type_to_ref(ty, rule_name)?;
        Ok(tr)
    }

    // ── Occurrence lowering ───────────────────────────────────────────────────

    fn lower_occurrence(
        &self,
        occ: Option<&AstOcc>,
        _rule_name: &str,
        meta: &PragmaMeta,
    ) -> Occurrence {
        let cap = |default: usize| -> Capacity {
            match meta.capacity {
                Some(n) => Capacity::Bounded(n),
                None => {
                    // Warn about default capacity usage
                    Capacity::Bounded(default)
                }
            }
        };

        match occ {
            None => Occurrence::Required,
            Some(AstOcc::Optional) => Occurrence::Optional,
            Some(AstOcc::ZeroOrMore) => Occurrence::ZeroOrMore {
                capacity: cap(self.default_capacity),
            },
            Some(AstOcc::OneOrMore) => Occurrence::OneOrMore {
                capacity: cap(self.default_capacity),
            },
            Some(AstOcc::Bounded { min, max }) => {
                let mn = min.unwrap_or(0) as u32;
                let mx = max.map(|n| n as u32);
                // If min == max we can use a fixed capacity
                let capacity = if let (Some(mn2), Some(mx2)) = (min, max) {
                    if mn2 == mx2 {
                        Capacity::Fixed(*mx2 as usize)
                    } else {
                        cap(mx.unwrap_or(self.default_capacity as u32) as usize)
                    }
                } else {
                    cap(self.default_capacity)
                };
                Occurrence::Bounded {
                    min: mn,
                    max: mx,
                    capacity,
                }
            }
        }
    }
}

/// `text` without the leading spaces its non-blank lines share (RFC 9165 §2.3,
/// `.det`).
fn dedent(text: &str) -> String {
    let indent = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    text.split_inclusive('\n')
        .map(|l| {
            if l.trim().is_empty() {
                l.trim_start_matches(' ')
            } else {
                &l[indent.min(l.len())..]
            }
        })
        .collect()
}

/// `a .plus b`, `a .cat b` or `a .det b` (RFC 9165 §2). `.plus` keeps the
/// target's kind: a float plus an integer is a float, an integer plus a float
/// the floor of the sum. `.cat` and `.det` join the strings' bytes, the result
/// the target's kind (text that must stay UTF-8); `.det` dedents both first.
/// A computed member's position in its map (`rest` is 0) and its text key's
/// constraints (dgtlrift/cddlc#136).
type KeyConstraints = (usize, Vec<Constraint>);

fn fold_computed(op: &str, a: LiteralValue, b: LiteralValue) -> Option<LiteralValue> {
    let int = |v: &LiteralValue| match v {
        LiteralValue::Uint(n) => Some(*n as i128),
        LiteralValue::Int(n) => Some(*n as i128),
        _ => None,
    };
    let from_i = |sum: i128| {
        if sum >= 0 {
            u64::try_from(sum).ok().map(LiteralValue::Uint)
        } else {
            i64::try_from(sum).ok().map(LiteralValue::Int)
        }
    };
    let bytes_of = |v: LiteralValue, dedented: bool| match v {
        LiteralValue::Text(t) => Some(if dedented { dedent(&t) } else { t }.into_bytes()),
        LiteralValue::Bytes(b) if dedented => {
            Some(dedent(&String::from_utf8(b).ok()?).into_bytes())
        }
        LiteralValue::Bytes(b) => Some(b),
        _ => None,
    };
    match op {
        "plus" => match (&a, &b) {
            (LiteralValue::Float(x), LiteralValue::Float(y)) => Some(LiteralValue::Float(x + y)),
            (LiteralValue::Float(x), y) => Some(LiteralValue::Float(x + int(y)? as f64)),
            (x, LiteralValue::Float(y)) => from_i(int(x)? + (*y).floor() as i128),
            (x, y) => from_i(int(x)? + int(y)?),
        },
        "cat" | "det" => {
            let text = matches!(a, LiteralValue::Text(_));
            if !matches!(a, LiteralValue::Text(_) | LiteralValue::Bytes(_)) {
                return None;
            }
            let mut joined = bytes_of(a, op == "det")?;
            joined.extend(bytes_of(b, op == "det")?);
            Some(if text {
                LiteralValue::Text(String::from_utf8(joined).ok()?)
            } else {
                LiteralValue::Bytes(joined)
            })
        }
        _ => None,
    }
}

/// The most alternatives group choices can make one map or array (the product
/// of the choices of the groups it includes), a guard against an exponential
/// number of types. WebDriver BiDi's `Command` has 33 (dgtlrift/cddlc#120).
const MAX_ALTERNATIVES: usize = 256;

/// The name of each alternative of a choice of maps, when they all have a member
/// under one key whose value is a text literal, a different one in each
/// (`method: "browser.close"` / `method: "session.end"`): that literal, made a
/// CDDL name (`browser.close`). `None` when there is no such key.
fn discriminants(choices: &[GroupChoice]) -> Option<Vec<String>> {
    use cddlc_parser::MemberKey;
    fn key_of(k: &MemberKey) -> Option<&str> {
        match k {
            MemberKey::Bareword(id) => Some(id.0.as_str()),
            MemberKey::Value(Value::Text(t)) => Some(t.as_str()),
            _ => None,
        }
    }
    // The text literal under `key` in `gc`.
    fn literal<'a>(gc: &'a GroupChoice, key: &str) -> Option<&'a str> {
        gc.entries.iter().find_map(|e| match &e.node.kind {
            MemberKind::KeyValue { key: k, value, .. }
                if e.node.occurrence.is_none() && key_of(&k.node) == Some(key) =>
            {
                match value.node.choices.as_slice() {
                    [t1] if t1.node.ops.is_empty() => match &t1.node.base.node {
                        Type2::Value(Value::Text(t)) => Some(t.as_str()),
                        _ => None,
                    },
                    _ => None,
                }
            }
            _ => None,
        })
    }
    let first = choices.first()?;
    for e in &first.entries {
        let MemberKind::KeyValue { key, .. } = &e.node.kind else {
            continue;
        };
        let Some(key) = key_of(&key.node) else {
            continue;
        };
        let Some(names) = choices
            .iter()
            .map(|gc| {
                literal(gc, key).map(|t| {
                    let n: String = t
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                                c
                            } else {
                                '-'
                            }
                        })
                        .collect();
                    n.trim_matches(['-', '.']).to_owned()
                })
            })
            .collect::<Option<Vec<String>>>()
        else {
            continue;
        };
        // Distinct, non-empty, and still distinct as identifiers.
        let mut seen = std::collections::HashSet::new();
        if names.iter().all(|n| {
            n.starts_with(|c: char| c.is_ascii_alphabetic())
                && seen.insert(n.replace(['.', '-', '_'], "").to_ascii_lowercase())
        }) {
            return Some(names);
        }
    }
    None
}

/// The one Type2 of a type with no choices or operators.
fn single_type2(ty: &Type) -> Option<&Type2> {
    match ty.choices.as_slice() {
        [t1] if t1.node.ops.is_empty() => Some(&t1.node.base.node),
        _ => None,
    }
}

/// `.default`, which says what an absent member means and nothing of its type.
fn is_default_op(op: &cddlc_parser::TypeOp) -> bool {
    matches!(op, cddlc_parser::TypeOp::Control { op, .. } if op.node == cddlc_parser::CtlOp::Default)
}

/// The type inside parentheses, `( type )`: a group of one entry that is a
/// bare type (no key, no occurrence).
fn paren_type(ty: &Type) -> Option<&Type> {
    let Some(Type2::Group(g)) = single_type2(ty) else {
        return None;
    };
    paren_type_of(&g.node)
}

/// The type of a parenthesized group of one bare type, `( type )`.
fn paren_type_of(g: &cddlc_parser::GroupEntry) -> Option<&Type> {
    let [gc] = g.choices.as_slice() else {
        return None;
    };
    let [e] = gc.entries.as_slice() else {
        return None;
    };
    if e.node.occurrence.is_some() {
        return None;
    }
    match &e.node.kind {
        MemberKind::Type(t) => Some(&t.node),
        _ => None,
    }
}

/// A group without its redundant parentheses: `( a: uint )` parses as a group
/// whose one entry is the parenthesized group.
fn strip_parens(g: &cddlc_parser::GroupEntry) -> &cddlc_parser::GroupEntry {
    if let [gc] = g.choices.as_slice() {
        if let [e] = gc.entries.as_slice() {
            if e.node.occurrence.is_none() {
                if let MemberKind::Type(t) = &e.node.kind {
                    if let Some(Type2::Group(inner)) = single_type2(&t.node) {
                        return strip_parens(&inner.node);
                    }
                }
            }
        }
    }
    g
}

// ── Topological sort ──────────────────────────────────────────────────────────

fn topo_sort(types: &IndexMap<SmolStr, TypeDef>) -> Result<Vec<SmolStr>, IrError> {
    let mut order: Vec<SmolStr> = Vec::new();
    let mut visited: HashSet<SmolStr> = HashSet::new();
    let mut in_stack: HashSet<SmolStr> = HashSet::new();

    for name in types.keys() {
        if !visited.contains(name.as_str()) {
            topo_visit(name, types, &mut order, &mut visited, &mut in_stack)?;
        }
    }
    Ok(order)
}

fn topo_visit(
    name: &SmolStr,
    types: &IndexMap<SmolStr, TypeDef>,
    order: &mut Vec<SmolStr>,
    visited: &mut HashSet<SmolStr>,
    in_stack: &mut HashSet<SmolStr>,
) -> Result<(), IrError> {
    if in_stack.contains(name.as_str()) {
        // Cycle detected — not a hard error for CBOR (mutual refs are ok in
        // practice for some targets), just emit in current order.
        return Ok(());
    }
    if visited.contains(name.as_str()) {
        return Ok(());
    }

    in_stack.insert(name.clone());

    if let Some(def) = types.get(name.as_str()) {
        for dep in collect_deps(def) {
            if types.contains_key(dep.as_str()) && !visited.contains(dep.as_str()) {
                topo_visit(&dep, types, order, visited, in_stack)?;
            }
        }
    }

    in_stack.remove(name.as_str());
    visited.insert(name.clone());
    order.push(name.clone());
    Ok(())
}

fn collect_deps(def: &TypeDef) -> Vec<SmolStr> {
    let mut deps = Vec::new();
    match def {
        TypeDef::Struct(s) => {
            for f in &s.fields {
                collect_typeref_deps(&f.ty, &mut deps);
            }
            for r in s.rest.iter().chain(&s.more_rests) {
                collect_typeref_deps(&r.key_ty, &mut deps);
                collect_typeref_deps(&r.val_ty, &mut deps);
            }
        }
        TypeDef::Enum(e) => {
            for v in &e.variants {
                collect_typeref_deps(&v.ty, &mut deps);
            }
        }
        TypeDef::Array(a) => collect_typeref_deps(&a.element, &mut deps),
        TypeDef::Map(m) => {
            collect_typeref_deps(&m.key_ty, &mut deps);
            collect_typeref_deps(&m.val_ty, &mut deps);
        }
        TypeDef::Alias(a) => collect_typeref_deps(&a.ty, &mut deps),
    }
    deps
}

fn collect_typeref_deps(tr: &TypeRef, out: &mut Vec<SmolStr>) {
    match tr {
        TypeRef::Named(n) => out.push(n.clone()),
        TypeRef::Choice(choices) => choices.iter().for_each(|c| collect_typeref_deps(c, out)),
        TypeRef::Tagged(_, inner) => collect_typeref_deps(inner, out),
        TypeRef::Primitive(_) => {}
    }
}

// ── Pragma metadata extraction ────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
struct PragmaMeta {
    capacity: Option<usize>,
    str_capacity: Option<usize>,
    regex_hook: Option<String>,
    doc: Option<String>,
    deprecated: bool,
    tag: Option<CborTag>,
}

impl PragmaMeta {
    fn from_pragmas(pragmas: &[Pragma]) -> Self {
        let mut m = Self::default();
        for p in pragmas {
            match &p.value {
                PragmaValue::Capacity(n) => m.capacity = Some(*n as usize),
                PragmaValue::StrCapacity(n) => m.str_capacity = Some(*n as usize),
                PragmaValue::RegexHook(s) => m.regex_hook = Some(s.clone()),
                PragmaValue::Doc(s) => m.doc = Some(s.clone()),
                PragmaValue::Deprecated => m.deprecated = true,
                _ => {}
            }
        }
        m
    }

    fn from_pragmas_with_capacity(
        pragmas: &[Pragma],
        cap: Option<usize>,
        str_cap: Option<usize>,
    ) -> Self {
        let mut m = Self::from_pragmas(pragmas);
        if m.capacity.is_none() {
            m.capacity = cap;
        }
        if m.str_capacity.is_none() {
            m.str_capacity = str_cap;
        }
        m
    }
}

// ── Utility helpers ───────────────────────────────────────────────────────────

/// A variant name for a text literal, usable as an identifier in every
/// backend: its ASCII words in PascalCase (`"free-space"` → `FreeSpace`,
/// `"text/plain"` → `TextPlain`), `Minus` for a leading `-` (`"-0"` →
/// `Minus0`, dgtlrift/cddlc#141), `V` before a leading digit and `Empty`
/// for no words at all.
fn literal_variant_name(s: &str) -> String {
    let mut out = String::new();
    if s.starts_with('-') {
        out.push_str("Minus");
    }
    for word in s.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut chars = word.chars();
        if let Some(f) = chars.next() {
            out.push(f.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        out.push_str("Empty");
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'V');
    }
    out
}

fn pascal_case(s: &str) -> String {
    s.split(|c: char| c == '-' || c == '_' || c == ' ')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect()
}

/// The type `#mt` or `#mt.ai` stands for (RFC 8610 §3.6), and its constraints.
/// For major types 0 and 1 an additional information below 24 is the value
/// itself; for 7 it picks a simple value or float width. Arrays, maps, bare
/// tags and other simple values aren't modelled, and are `any`.
impl LowerCtx<'_> {
    /// The one tag number a type given for it stands for (RFC 9682 §3.2):
    /// an unsigned integer, or a rule that is one (`TAG = 1234`). `None` for
    /// a type of several numbers (`uint`, `1..5`).
    /// The literal a type is, when it's exactly one: a literal, a rule or a
    /// parenthesized type that is one, or `.plus` / `.cat` / `.det` of such
    /// (RFC 9165 §2), as `"full-date" .cat rfc3339` with `rfc3339 = '...'`.
    fn const_value(&self, t: &Type, depth: usize) -> Option<LiteralValue> {
        if depth > 32 {
            return None;
        }
        let [t1] = t.choices.as_slice() else {
            return None;
        };
        let t1 = &t1.node;
        let mut v = self.const_value_of(&t1.base.node, depth + 1)?;
        for op in &t1.ops {
            let cddlc_parser::TypeOp::Control { op, operand } = op else {
                return None;
            };
            let cddlc_parser::CtlOp::Other(name) = &op.node else {
                return None;
            };
            if !matches!(name.as_str(), "plus" | "cat" | "det") {
                return None;
            }
            let w = self.const_value_of(&operand.node, depth + 1)?;
            v = fold_computed(name, v, w)?;
        }
        Some(v)
    }

    fn const_value_of(&self, t2: &Type2, depth: usize) -> Option<LiteralValue> {
        if depth > 32 {
            return None;
        }
        match t2 {
            Type2::Value(v) => Some(lower_value(v)),
            Type2::Typename { name, args } if args.is_empty() => {
                self.module.rules.iter().find_map(|r| match &r.node.kind {
                    cddlc_parser::RuleKind::Type { ty, extend: false }
                        if r.node.name.node.as_str() == name.node.as_str()
                            && r.node.generic_params.is_empty() =>
                    {
                        self.const_value(&ty.node, depth + 1)
                    }
                    _ => None,
                })
            }
            Type2::Group(g) => match strip_parens(&g.node).choices.as_slice() {
                [gc] => match gc.entries.as_slice() {
                    [e] if e.node.occurrence.is_none() => match &e.node.kind {
                        MemberKind::Type(t) => self.const_value(&t.node, depth + 1),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            },
            // A choice from a group of one member (`&(type: 0)`, RFC 9290's
            // tunnel-7807) is that member's value.
            Type2::EnumGroup(g) => match strip_parens(&g.node).choices.as_slice() {
                [gc] => match gc.entries.as_slice() {
                    [e] if e.node.occurrence.is_none() => match &e.node.kind {
                        MemberKind::KeyValue { value, .. } => {
                            self.const_value(&value.node, depth + 1)
                        }
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// `ty` without a parenthesized type that operators apply to: `("a" .cat
    /// "b") .cat "c"` as the literal it computes to, `(tstr) .size 3` as `tstr
    /// .size 3`. A parenthesized choice with operators (`(1 / 2) .ne 1`) isn't
    /// supported as a rule (it was taken for a map); a member's is left as it
    /// is (`? origin: ("viewport" / "document") .default "viewport"`).
    fn without_parens(&self, ty: &Type, rule: &str, rule_level: bool) -> Result<Type, IrError> {
        let [c] = ty.choices.as_slice() else {
            return Ok(ty.clone());
        };
        let t1 = &c.node;
        let Type2::Group(g) = &t1.base.node else {
            return Ok(ty.clone());
        };
        if t1.ops.is_empty() {
            return Ok(ty.clone());
        }
        let inner = match strip_parens(&g.node).choices.as_slice() {
            [gc] => match gc.entries.as_slice() {
                [e] if e.node.occurrence.is_none() => match &e.node.kind {
                    MemberKind::Type(t) => t.node.clone(),
                    _ => return Ok(ty.clone()),
                },
                _ => return Ok(ty.clone()),
            },
            _ => return Ok(ty.clone()),
        };
        let one = |t2: Type2, ops: Vec<cddlc_parser::TypeOp>| Type {
            choices: vec![Spanned::new(
                cddlc_parser::Type1 {
                    base: Spanned::new(t2, t1.base.span),
                    ops,
                },
                c.span,
            )],
        };
        if let Some(v) = self.const_value(ty, 0) {
            let v = match v {
                LiteralValue::Uint(n) => Value::Uint(n),
                LiteralValue::Int(n) => Value::Int(n),
                LiteralValue::Float(f) => Value::Float(f),
                LiteralValue::Text(t) => Value::Text(t),
                LiteralValue::Bytes(b) => Value::Bytes(b),
                LiteralValue::Bool(_) | LiteralValue::Null => return Ok(ty.clone()),
            };
            return Ok(one(Type2::Value(v), vec![]));
        }
        match inner.choices.as_slice() {
            [ic] if ic.node.ops.is_empty() => Ok(one(ic.node.base.node.clone(), t1.ops.clone())),
            _ if !rule_level => Ok(ty.clone()),
            _ => Err(IrError::Unsupported {
                rule: rule.into(),
                reason: "a control operator or range on a parenthesized choice or operation \
                         (`(a / b) .op x`)"
                    .into(),
            }),
        }
    }

    /// A member whose key is a type that is one literal (`(X .plus 1) => int`
    /// with `X = 0`, RFC 9165 Figure 1) as a member with that literal key.
    fn literal_key(
        &self,
        entry: &Spanned<cddlc_parser::MemberEntry>,
    ) -> Spanned<cddlc_parser::MemberEntry> {
        let MemberKind::KeyValue { key, value, cut } = &entry.node.kind else {
            return entry.clone();
        };
        let cddlc_parser::MemberKey::Type(t) = &key.node else {
            return entry.clone();
        };
        let v = match self.const_value(t, 0) {
            Some(LiteralValue::Uint(n)) => Value::Uint(n),
            Some(LiteralValue::Int(n)) => Value::Int(n),
            Some(LiteralValue::Text(s)) => Value::Text(s),
            Some(LiteralValue::Bytes(b)) => Value::Bytes(b),
            _ => return entry.clone(),
        };
        let mut out = entry.clone();
        out.node.kind = MemberKind::KeyValue {
            key: Spanned::new(cddlc_parser::MemberKey::Value(v), key.span),
            value: value.clone(),
            cut: *cut,
        };
        out
    }

    fn tag_number(&self, t: &Type, depth: usize) -> Option<u64> {
        match self.head_numbers(t, depth)?.as_slice() {
            [(a, b)] if a == b => Some(*a),
            _ => None,
        }
    }

    /// The numbers a head-number type names (RFC 9682 §3.2), as inclusive
    /// ranges: an unsigned integer, a range of them, `uint`, a choice of these,
    /// or a rule that is one. `None` when the type isn't a set of unsigned
    /// integers cddlc can work out.
    fn head_numbers(&self, t: &Type, depth: usize) -> Option<Vec<(u64, u64)>> {
        if depth > 16 {
            return None;
        }
        let mut out = Vec::new();
        for c in &t.choices {
            let t1 = &c.node;
            match t1.ops.as_slice() {
                [] => out.extend(self.head_numbers_of(&t1.base.node, depth)?),
                [cddlc_parser::TypeOp::Range { upper, inclusive }] => {
                    let lo = self.one_number(&t1.base.node, depth)?;
                    let hi = self.one_number(&upper.node, depth)?;
                    let hi = if *inclusive { hi } else { hi.checked_sub(1)? };
                    if lo <= hi {
                        out.push((lo, hi));
                    }
                }
                _ => return None,
            }
        }
        // Sorted and merged, so one number reads as one range.
        out.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (lo, hi) in out {
            match merged.last_mut() {
                Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
                _ => merged.push((lo, hi)),
            }
        }
        Some(merged)
    }

    fn head_numbers_of(&self, t2: &Type2, depth: usize) -> Option<Vec<(u64, u64)>> {
        match t2 {
            Type2::Value(Value::Uint(n)) => Some(vec![(*n, *n)]),
            Type2::Typename { name, args } if args.is_empty() => {
                if name.node.as_str() == "uint" {
                    return Some(vec![(0, u64::MAX)]);
                }
                self.module.rules.iter().find_map(|r| match &r.node.kind {
                    cddlc_parser::RuleKind::Type { ty, extend: false }
                        if r.node.name.node.as_str() == name.node.as_str() =>
                    {
                        self.head_numbers(&ty.node, depth + 1)
                    }
                    _ => None,
                })
            }
            Type2::Group(g) => match strip_parens(&g.node).choices.as_slice() {
                [gc] => match gc.entries.as_slice() {
                    [e] if e.node.occurrence.is_none() => match &e.node.kind {
                        MemberKind::Type(t) => self.head_numbers(&t.node, depth + 1),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    fn one_number(&self, t2: &Type2, depth: usize) -> Option<u64> {
        match self.head_numbers_of(t2, depth)?.as_slice() {
            [(a, b)] if a == b => Some(*a),
            _ => None,
        }
    }

    /// The constraint of a tag whose number is a type of several numbers
    /// (`#6.<1668546817..1668612095>(bstr)`): the numbers and the content, for
    /// `cddlc validate`; generated code holds the item as `any`.
    fn tag_numbers_constraint(
        &mut self,
        tag: &Type,
        inner: &Type,
        rule: &str,
    ) -> Result<Vec<Constraint>, IrError> {
        let Some(numbers) = self.head_numbers(tag, 0) else {
            self.warn_once(
                rule,
                "its tag number is a type cddlc can't reduce to numbers (`#6.<type>(...)`, \
                 RFC 9682): it's held as any item, and neither the tag number nor its content is \
                 checked"
                    .into(),
            );
            return Ok(vec![]);
        };
        self.warn_once(
            rule,
            "its tag number is a type of several numbers (`#6.<type>(...)`, RFC 9682): \
             generated code holds it as any item; cddlc validate checks the tag number and \
             content"
                .into(),
        );
        let (ty, constraints) = self.lower_type_to_ref(inner, rule)?;
        Ok(vec![Constraint::TagNumbers {
            numbers,
            ty: Box::new(ty),
            constraints,
        }])
    }

    /// `#7.<type>` (RFC 9682 §3.2): one number is `#7.n`; `20` and `21`
    /// together are `bool`; any other is any simple value or float, held as any.
    fn simple_by(&mut self, arg: &Type, rule: &str) -> (TypeRef, Vec<Constraint>) {
        match self.head_numbers(arg, 0).as_deref() {
            Some([(a, b)]) if a == b => major_type(7, Some(*a)),
            Some([(20, 21)]) => (TypeRef::Primitive(Primitive::Bool), vec![]),
            _ => {
                self.warn_once(
                    rule,
                    "its simple value is a type of several numbers (`#7.<type>`, RFC 9682): \
                     it's held as any item, and not checked"
                        .into(),
                );
                (TypeRef::Primitive(Primitive::Any), vec![])
            }
        }
    }

    /// An unchecked-construct warning, once per rule: a member's type may be
    /// lowered more than once.
    fn warn_once(&mut self, rule: &str, message: String) {
        let w = IrWarning {
            rule: Some(rule.to_owned()),
            message,
            kind: crate::error::IrWarningKind::UncheckedControlOp,
        };
        if !self
            .warnings
            .iter()
            .any(|x| x.rule == w.rule && x.message == w.message)
        {
            self.warnings.push(w);
        }
    }
}

fn major_type(mt: u8, ai: Option<u64>) -> (TypeRef, Vec<Constraint>) {
    let p = TypeRef::Primitive;
    match (mt, ai) {
        (0, Some(n)) if n < 24 => (
            p(Primitive::Uint),
            vec![Constraint::Eq(LiteralValue::Uint(n))],
        ),
        (0, _) => (p(Primitive::Uint), vec![]),
        (1, Some(n)) if n < 24 => (
            p(Primitive::Int),
            vec![Constraint::Eq(LiteralValue::Int(-1 - n as i64))],
        ),
        (1, _) => (
            p(Primitive::Int),
            vec![Constraint::ValueRangeInt {
                min: None,
                max: Some(-1),
                inclusive: true,
            }],
        ),
        (2, _) => (p(Primitive::Bstr), vec![]),
        (3, _) => (p(Primitive::Tstr), vec![]),
        (7, Some(20)) => (
            p(Primitive::Bool),
            vec![Constraint::Eq(LiteralValue::Bool(false))],
        ),
        (7, Some(21)) => (
            p(Primitive::Bool),
            vec![Constraint::Eq(LiteralValue::Bool(true))],
        ),
        (7, Some(22)) => (p(Primitive::Null), vec![]),
        (7, Some(23)) => (p(Primitive::Undefined), vec![]),
        (7, Some(25)) => (p(Primitive::Float16), vec![]),
        (7, Some(26)) => (p(Primitive::Float32), vec![]),
        (7, Some(27)) => (p(Primitive::Float64), vec![]),
        _ => (p(Primitive::Any), vec![]),
    }
}

fn literal_to_typeref(lit: &LiteralValue) -> TypeRef {
    match lit {
        LiteralValue::Bool(_) => TypeRef::Primitive(Primitive::Bool),
        LiteralValue::Null => TypeRef::Primitive(Primitive::Null),
        LiteralValue::Uint(_) => TypeRef::Primitive(Primitive::Uint),
        LiteralValue::Int(_) => TypeRef::Primitive(Primitive::Int),
        LiteralValue::Float(_) => TypeRef::Primitive(Primitive::Float),
        LiteralValue::Bytes(_) => TypeRef::Primitive(Primitive::Bstr),
        LiteralValue::Text(_) => TypeRef::Primitive(Primitive::Tstr),
    }
}

fn primitive_to_prelude_name(p: &Primitive) -> &'static str {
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

fn type_to_name(ty: &Type) -> String {
    if ty.choices.len() == 1 {
        match &ty.choices[0].node.base.node {
            Type2::Typename { name, .. } => name.node.as_str().replace('-', "_"),
            Type2::Value(Value::Uint(n)) => format!("u{n}"),
            Type2::Value(Value::Int(n)) => format!("i{n}"),
            _ => "anon".into(),
        }
    } else {
        "choice".into()
    }
}

/// The value of a bare `true` or `false` prelude type name, which (RFC 8610
/// Appendix D) admit only that one value.
fn bool_value_name(t2: &Type2) -> Option<bool> {
    match t2 {
        Type2::Typename { name, args } if args.is_empty() => match name.node.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The rule a member's key names, when the key is just that rule
/// (`base-name => tstr`), with no generic arguments or operators.
fn key_rule_name(me: &cddlc_parser::MemberEntry) -> Option<SmolStr> {
    let MemberKind::KeyValue { key, .. } = &me.kind else {
        return None;
    };
    let cddlc_parser::MemberKey::Type(t) = &key.node else {
        return None;
    };
    let [t1] = t.choices.as_slice() else {
        return None;
    };
    match &t1.node.base.node {
        Type2::Typename { name, args } if args.is_empty() && t1.node.ops.is_empty() => {
            Some(name.node.as_str().into())
        }
        // `&(type: 0)`: named after its one member.
        Type2::EnumGroup(g) if t1.node.ops.is_empty() => match g.node.choices.as_slice() {
            [gc] => match gc.entries.as_slice() {
                [e] => match &e.node.kind {
                    MemberKind::KeyValue { key, .. } => match &key.node {
                        cddlc_parser::MemberKey::Bareword(id) => Some(id.0.clone()),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// The name an integer label had before members were named after its rule:
/// `field_0`, `field_minus2`.
fn numeric_label_name(key: &FieldKey) -> Option<SmolStr> {
    match key {
        FieldKey::Uint(n) => Some(format!("field_{n}").into()),
        FieldKey::Int(n) if *n < 0 => Some(format!("field_minus{}", n.unsigned_abs()).into()),
        FieldKey::Int(n) => Some(format!("field_{n}").into()),
        _ => None,
    }
}

/// A member name as the backends see it: `base-name`, `base_name` and
/// `baseName` are one name.
fn name_folded(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

impl LowerCtx<'_> {
    fn unclash_label_names(&mut self) {
        for (type_name, def) in self.output.iter_mut() {
            let TypeDef::Struct(st) = def else { continue };
            let folded: Vec<String> = st.fields.iter().map(|f| name_folded(&f.name)).collect();
            for i in 0..st.fields.len() {
                let Some(numeric) = numeric_label_name(&st.fields[i].key) else {
                    continue;
                };
                if st.fields[i].name == numeric
                    || !folded
                        .iter()
                        .enumerate()
                        .any(|(j, n)| j != i && *n == folded[i])
                {
                    continue;
                }
                let old = std::mem::replace(&mut st.fields[i].name, numeric.clone());
                if let Some(src) = self.sources.fields.shift_remove(&(type_name.clone(), old)) {
                    self.sources
                        .fields
                        .insert((type_name.clone(), numeric), src);
                }
            }
        }
    }
}

/// An occurrence's fewest and most repeats (`None`: no most); none written is
/// exactly once (RFC 8610 §3.2).
fn occ_bounds(o: Option<&AstOcc>) -> (u64, Option<u64>) {
    match o {
        None => (1, Some(1)),
        Some(AstOcc::Optional) => (0, Some(1)),
        Some(AstOcc::ZeroOrMore) => (0, None),
        Some(AstOcc::OneOrMore) => (1, None),
        Some(AstOcc::Bounded { min, max }) => (min.unwrap_or(0), *max),
    }
}

/// The occurrence of repeats from `min` to `max`, as written most simply.
fn bounds_occ(min: u64, max: Option<u64>) -> Option<AstOcc> {
    match (min, max) {
        (1, Some(1)) => None,
        (0, Some(1)) => Some(AstOcc::Optional),
        (0, None) => Some(AstOcc::ZeroOrMore),
        (1, None) => Some(AstOcc::OneOrMore),
        (min, max) => Some(AstOcc::Bounded {
            min: Some(min),
            max,
        }),
    }
}

/// What a tag rule holds (`Lowerer::tag_rule`).
enum TagRule<'a> {
    /// The prelude's tag's content, lowered.
    Prelude(TypeRef),
    /// A rule's `#6.n(T)`: `T`.
    Content(&'a Type),
}
