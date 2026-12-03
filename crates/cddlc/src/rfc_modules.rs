//! The built-in module collection (dgtlrift/cddlc#112): the CDDL of published
//! RFCs, by name (`rfc9052`), for `;# import` and `;# include`, as cabo/cddlc
//! has. An empty entry in `CDDL_INCLUDE_PATH` (and its default, `.:`) stands for
//! it. The files are the RFCs' extracted CDDL: IETF Code Components, under the
//! Revised BSD License (see each RFC's copyright notice).

/// A built-in module's source, by name (`rfc9052`, or `rfc9052.cddl`).
pub fn get(name: &str) -> Option<&'static str> {
    let name = name.strip_suffix(".cddl").unwrap_or(name);
    MODULES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, src)| *src)
}

/// The built-in modules' names.
pub fn names() -> impl Iterator<Item = &'static str> {
    MODULES.iter().map(|(n, _)| *n)
}

const MODULES: &[(&str, &str)] = &[
    ("rfc8727", include_str!("../tests/corpus/rfc/rfc8727.cddl")),
    ("rfc8927", include_str!("../tests/corpus/rfc/rfc8927.cddl")),
    ("rfc8990", include_str!("../tests/corpus/rfc/rfc8990.cddl")),
    ("rfc9052", include_str!("../tests/corpus/rfc/rfc9052.cddl")),
    ("rfc9053", include_str!("../tests/corpus/rfc/rfc9053.cddl")),
    ("rfc9054", include_str!("../tests/corpus/rfc/rfc9054.cddl")),
    ("rfc9090", include_str!("../tests/corpus/rfc/rfc9090.cddl")),
    ("rfc9115", include_str!("../tests/corpus/rfc/rfc9115.cddl")),
    ("rfc9164", include_str!("../tests/corpus/rfc/rfc9164.cddl")),
    ("rfc9165", include_str!("../tests/corpus/rfc/rfc9165.cddl")),
    ("rfc9171", include_str!("../tests/corpus/rfc/rfc9171.cddl")),
    ("rfc9173", include_str!("../tests/corpus/rfc/rfc9173.cddl")),
    ("rfc9177", include_str!("../tests/corpus/rfc/rfc9177.cddl")),
    ("rfc9202", include_str!("../tests/corpus/rfc/rfc9202.cddl")),
    ("rfc9203", include_str!("../tests/corpus/rfc/rfc9203.cddl")),
    ("rfc9237", include_str!("../tests/corpus/rfc/rfc9237.cddl")),
    ("rfc9277", include_str!("../tests/corpus/rfc/rfc9277.cddl")),
    ("rfc9290", include_str!("../tests/corpus/rfc/rfc9290.cddl")),
    ("rfc9321", include_str!("../tests/corpus/rfc/rfc9321.cddl")),
    ("rfc9338", include_str!("../tests/corpus/rfc/rfc9338.cddl")),
    ("rfc9360", include_str!("../tests/corpus/rfc/rfc9360.cddl")),
    ("rfc9393", include_str!("../tests/corpus/rfc/rfc9393.cddl")),
    ("rfc9431", include_str!("../tests/corpus/rfc/rfc9431.cddl")),
    ("rfc9526", include_str!("../tests/corpus/rfc/rfc9526.cddl")),
    ("rfc9528", include_str!("../tests/corpus/rfc/rfc9528.cddl")),
    ("rfc9581", include_str!("../tests/corpus/rfc/rfc9581.cddl")),
    ("rfc9597", include_str!("../tests/corpus/rfc/rfc9597.cddl")),
];
