//! Generated Go is as gofmt writes it: an enum's constructors, a `.bits`
//! check on bytes, and a member that may be null were not (gofmt expanded
//! them). Runs gofmt when it's on PATH; CI runs it over every reference schema
//! (scripts/check-generated-format.sh).

use std::path::PathBuf;
use std::process::Command;

use backend_go::GoBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "entry = javascript-entry-with-a-long-name / generic-entry-with-a-long-name\n\
                      javascript-entry-with-a-long-name = { js: tstr }\n\
                      generic-entry-with-a-long-name = { other: uint }\n\
                      flags = { mask: bstr .bits wide-bits }\n\
                      wide-bits = &( lo: 0, hi: 9 )\n\
                      info = { id: tstr, children: info-list / null }\n\
                      info-list = [* info]";

fn sources(format: Format) -> Vec<(String, String)> {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    GoBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .filter(|f| f.path.ends_with(".go"))
        .map(|f| (f.path, f.content))
        .collect()
}

#[test]
fn the_shapes_gofmt_expanded_are_written_expanded() {
    let src: String = sources(Format::Cbor).into_iter().map(|(_, c)| c).collect();
    assert!(src.contains("maskFits(v.Mask, []byte{"), "{src}");
    assert!(
        src.contains(
            "encOrNull(v.Children == nil, func() ([]byte, error) { return marshal(*v.Children) })"
        ),
        "{src}"
    );
    assert!(!src.contains("encNull() }; return"), "{src}");
    // No constructor on one line: gofmt splits a long one.
    assert!(
        !src.lines()
            .any(|l| l.starts_with("func New") && l.ends_with('}')),
        "{src}"
    );
}

#[test]
fn gofmt_leaves_generated_go_as_it_is() {
    if Command::new("gofmt").arg("-h").output().is_err() {
        eprintln!("gofmt isn't on PATH: skipped");
        return;
    }
    for format in [Format::Cbor, Format::Json] {
        for (path, content) in sources(format) {
            let out = Command::new("gofmt")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .and_then(|mut c| {
                    use std::io::Write;
                    c.stdin
                        .take()
                        .expect("stdin")
                        .write_all(content.as_bytes())?;
                    c.wait_with_output()
                })
                .expect("gofmt");
            assert!(out.status.success(), "{path}: gofmt failed");
            let formatted = String::from_utf8(out.stdout).expect("utf-8");
            assert_eq!(
                formatted, content,
                "{path} ({format:?}): gofmt would change it"
            );
        }
    }
}
