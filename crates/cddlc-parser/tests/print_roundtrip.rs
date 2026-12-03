//! CDDL printed from the AST parses back to the same rules (dgtlrift/cddlc#112):
//! every reference and published schema, printed twice, prints the same.

use std::path::{Path, PathBuf};

use cddlc_parser::{parse_cddl, print};

fn files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut out = Vec::new();
    for dir in [
        "backend-buildtest/schemas",
        "cddlc/tests/corpus/rfc",
        "cddlc/tests/corpus/webdriver-bidi",
    ] {
        for e in std::fs::read_dir(root.join(dir)).expect(dir) {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "cddl") {
                out.push(p);
            }
        }
    }
    out.sort();
    assert!(out.len() > 60, "{}", out.len());
    out
}

#[test]
fn every_schema_prints_and_parses_back() {
    let mut problems = Vec::new();
    for f in files() {
        let src = std::fs::read_to_string(&f).unwrap();
        let Ok(first) = parse_cddl(&src, f.clone()) else {
            continue; // the corpus test covers what doesn't parse
        };
        let text = print::rules(first.value.rules.iter().map(|r| &r.node));
        let second = match parse_cddl(&text, f.clone()) {
            Ok(m) => m.value,
            Err(e) => {
                problems.push(format!(
                    "{}: printed text doesn't parse: {e}\n{text}",
                    f.display()
                ));
                continue;
            }
        };
        let again = print::rules(second.rules.iter().map(|r| &r.node));
        if again != text {
            problems.push(format!("{}: printing isn't stable", f.display()));
        }
        let names = |m: &cddlc_parser::CddlModule| -> Vec<String> {
            m.rules
                .iter()
                .map(|r| r.node.name.node.0.to_string())
                .collect()
        };
        if names(&first.value) != names(&second) {
            problems.push(format!("{}: rules differ", f.display()));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

#[test]
fn literals_print_as_they_parse() {
    let src = "a = \"q\\\" \\\\ \\n \\u{7f} \u{2318}\"\nb = 'it\\'s\n'\nc = h'00ff'\nd = 1.5e+300\ne = -3\n";
    let m = parse_cddl(src, PathBuf::from("t.cddl")).unwrap().value;
    let text = print::rules(m.rules.iter().map(|r| &r.node));
    assert_eq!(
        text,
        "a = \"q\\\" \\\\ \\n \\u{7f} \u{2318}\"\nb = 'it\\'s\n'\nc = h'00ff'\nd = 1.5e300\ne = -3\n"
    );
}

#[test]
fn maps_print_a_member_a_line() {
    let src = "k = { 1 => tstr / int, ? 2 => bstr, * label => values }\nlabel = int / tstr\n";
    let m = parse_cddl(src, PathBuf::from("t.cddl")).unwrap().value;
    assert_eq!(
        print::rule(&m.rules[0].node),
        "k = {\n  1 => tstr / int,\n  ? 2 => bstr,\n  * label => values,\n}"
    );
}
