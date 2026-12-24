fn main() {
    let path = std::env::args().nth(1).unwrap();
    let src = std::fs::read_to_string(&path).unwrap();
    let m = cddlc_parser::parse_cddl(&src, path.into()).unwrap().value;
    match cddlc_ir::lower(&m, 16, 64) {
        Ok(r) => {
            println!("root={}", r.module.root);
            for (n, d) in &r.module.types {
                println!("{n}: {d:?}");
            }
        }
        Err(e) => println!("LOWER ERROR: {e}"),
    }
}
