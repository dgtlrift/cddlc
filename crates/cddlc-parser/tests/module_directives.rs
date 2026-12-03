//! The module structure directives of draft-ietf-cbor-cddl-modules
//! (dgtlrift/cddlc#112): `;# import` / `;# include`, with `from` and `as`.

use std::path::PathBuf;

use cddlc_parser::modules::{directives, references, rename_references, DirectiveKind};
use cddlc_parser::parse_cddl;

#[test]
fn the_drafts_examples() {
    let src = "start = COSE_Key\n\
               ;# import rfc9052\n\
               ;# import rfc9052 as cose\n\
               ;# include label, values from rfc9052\n\
               ;# import cose.empty_or_serialized_map from rfc9052 as cose\n\
               ;# include * from rfc9237\n";
    let d = directives(src).expect("directives");
    assert_eq!(d.len(), 5);
    assert_eq!(d[0].kind, DirectiveKind::Import);
    assert_eq!(
        (
            d[0].module.as_str(),
            d[0].names.clone(),
            d[0].namespace.clone()
        ),
        ("rfc9052", None, None)
    );
    assert_eq!(d[0].line, 2);
    assert_eq!(d[1].namespace.as_deref(), Some("cose"));
    assert_eq!(d[2].kind, DirectiveKind::Include);
    assert_eq!(
        d[2].names,
        Some(vec!["label".to_string(), "values".to_string()])
    );
    assert_eq!(
        d[3].names,
        Some(vec!["cose.empty_or_serialized_map".to_string()])
    );
    assert_eq!(d[3].namespace.as_deref(), Some("cose"));
    assert_eq!(d[4].names, Some(vec!["*".to_string()]));
}

#[test]
fn other_comments_are_comments() {
    let src = "; a comment\n;#another note\n; # import rfc9052\n;# todo: later\nx = uint\n";
    assert!(directives(src).expect("directives").is_empty());
}

#[test]
fn a_malformed_directive_is_an_error() {
    for bad in [
        ";# import\n",
        ";# import from rfc9052\n",
        ";# import rfc9052 as\n",
        ";# import rfc9052 cose\n",
        ";# include ../secret\n",
    ] {
        assert!(directives(bad).is_err(), "{bad:?}");
    }
}

fn rule(src: &str) -> cddlc_parser::Rule {
    parse_cddl(src, PathBuf::from("t.cddl"))
        .expect("parse")
        .value
        .rules[0]
        .node
        .clone()
}

#[test]
fn references_and_their_renaming() {
    let r = rule("COSE_Key = { 1 => tstr / label, ~base, * label => values, k: [* entry<tstr>], t: #6.1(x) .and y }");
    let refs: Vec<String> = references(&r).into_iter().map(|s| s.to_string()).collect();
    assert_eq!(refs, ["base", "entry", "label", "tstr", "values", "x", "y"]);
    let mut r2 = r.clone();
    rename_references(&mut r2, &mut |n| {
        (n != "tstr").then(|| format!("cose.{n}").into())
    });
    let refs: Vec<String> = references(&r2).into_iter().map(|s| s.to_string()).collect();
    assert_eq!(
        refs,
        [
            "cose.base",
            "cose.entry",
            "cose.label",
            "cose.values",
            "cose.x",
            "cose.y",
            "tstr"
        ]
    );
    // A rule's own generic parameters aren't references.
    let g = rule("pair<T> = [T, T, other]");
    let refs: Vec<String> = references(&g).into_iter().map(|s| s.to_string()).collect();
    assert_eq!(refs, ["other"]);
}
