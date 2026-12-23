//! The published-schema corpus's cases (dgtlrift/cddlc#113): what each schema
//! is expected to do. Shared by `cddlc`'s corpus test, which generates them,
//! and `backend-buildtest`'s, which builds what generates (dgtlrift/cddlc#143).

/// What a schema is expected to do.
pub enum Expect {
    /// Lowers, and generates in every language and format.
    Ok,
    /// Fails with an error containing this text; the issue tracks the gap.
    Fails(&'static str, u32),
    /// A map's other entries have integer keys: generates in CBOR in the
    /// languages that hold them, and is refused, with a reason, in JSON (whose
    /// objects have text keys, dgtlrift/cddlc#136) and in the others
    /// (dgtlrift/cddlc#181). The languages listed are refused in CBOR too,
    /// with an error containing the text; the issue tracks the gap.
    IntKeyedOthers(&'static [(&'static str, &'static str, u32)]),
}

/// The languages whose CBOR output holds a map's other entries with integer
/// keys (dgtlrift/cddlc#136, #181).
pub const INT_KEYED_OTHERS: &[&str] = &[
    "rust", "c", "cpp", "csharp", "nodejs", "python", "dart", "go", "java", "lua", "php", "swift",
];

/// A schema: its files (rules it uses from another RFC come first), and what
/// it should do.
pub struct Case {
    pub files: &'static [&'static str],
    pub expect: Expect,
}

pub const CASES: &[Case] = &[
    // Its keys are rules that are literals (`iodef-version => text` with
    // `iodef-version = 1`), worked out as such (dgtlrift/cddlc#137).
    Case {
        files: &["rfc/rfc8727.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc8927.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc8990.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc8990-cleaned.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9052.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        files: &["rfc/rfc9053.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        files: &["rfc/rfc9054.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9090.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9115.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9164.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9165.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9171.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9173.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9177.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9202.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9203.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        files: &["rfc/rfc9237.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9277.cddl"],
        expect: Expect::Ok,
    },
    // `&(type: 0) => ~uri` is the literal key 0 (dgtlrift/cddlc#136).
    Case {
        files: &["rfc/rfc9290.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9321.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9338.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        files: &["rfc/rfc9360.cddl"],
        expect: Expect::Ok,
    },
    Case {
        // `any-attribute`'s `label` is `text / int`.
        files: &["rfc/rfc9393.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        // `any-attribute`'s `label` is `text / int`.
        files: &["rfc/rfc9393-concise-swid-tag.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        // COSE_Sign's figure uses `cose-label` and `cose-values` from
        // COSE_Sign1's.
        files: &[
            "rfc/rfc9393.cddl",
            "rfc/rfc9393-sign1.cddl",
            "rfc/rfc9393-sign.cddl",
        ],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        files: &["rfc/rfc9393-sign1.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        // `any-attribute`'s `label` is `text / int`.
        files: &["rfc/rfc9393-concise-swid-tag.cddl", "rfc/rfc9393-tags.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        files: &["rfc/rfc9431.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9526.cddl"],
        expect: Expect::Ok,
    },
    Case {
        // `header_map` is COSE's (RFC 9052).
        files: &["rfc/rfc9052.cddl", "rfc/rfc9528.cddl"],
        expect: Expect::IntKeyedOthers(&[]),
    },
    Case {
        // `etime-framework`'s several computed keys lower (dgtlrift/cddlc#136);
        // its repeated group socket lowers (#135); `~time` unwraps a tag
        // (#435). `etime-detailed`'s other entries have `uint` and
        // `nint / text` keys, which C can't yet tell apart.
        files: &["rfc/rfc9581.cddl"],
        expect: Expect::IntKeyedOthers(&[(
            "c",
            "C can't yet tell this computed key's type from the others'",
            136,
        )]),
    },
    Case {
        files: &["rfc/rfc9594-error-handling.cddl"],
        expect: Expect::Ok,
    },
    // `#6.<TAG_FOR_THIS_SEMANTICS>(scope)`: a tag number given as a type
    // (RFC 9682, dgtlrift/cddlc#137). It, and the files below that import
    // another RFC's rules, bring them in with `;# include` / `;# import`
    // from the built-in modules (dgtlrift/cddlc#112).
    Case {
        files: &["rfc/rfc9594-example-extended-scope-aif.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9594-example-extended-scope-text.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9594-example-scope-aif.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9594-example-scope-text.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9594-get_creds.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9594-sign_info_entry-with-a-gene.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9594-sign_info-parameter.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["rfc/rfc9597.cddl"],
        expect: Expect::Ok,
    },
    Case {
        files: &["webdriver-bidi/webdriver-bidi.cddl"],
        expect: Expect::Ok,
    },
];
