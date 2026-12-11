// The types and CBOR codec, generated from the shared schema into OUT_DIR
// (src/main.rs includes them as `model`). Reruns when the schema changes.
fn main() {
    cddlc::Build::new()
        .file("../schema/coap-device.cddl")
        .generate()
        .expect("cddlc");
}
