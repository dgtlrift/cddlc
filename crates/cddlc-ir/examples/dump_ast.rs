// Temporary: print the parsed AST rules of a CDDL file.
fn main() {
    let path = std::env::args().nth(1).expect("path");
    let src = std::fs::read_to_string(&path).unwrap();
    let m = cddlc_parser::parse_cddl(&src, path.into())
        .expect("parse")
        .value;
    for r in &m.rules {
        println!("{} => {:?}\n", r.node.name.node.0, r.node.kind);
    }
}
