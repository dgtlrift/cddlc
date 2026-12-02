//! A member named by a quoted key can hold any text (dgtlrift/cddlc#271):
//! every character that isn't a letter or digit separates words, and a name
//! that starts with a digit gets a leading `_`.

use cddlc_codegen::{to_pascal_case, to_snake_case};

#[test]
fn snake_case_of_quoted_keys() {
    assert_eq!(to_snake_case("odd key"), "odd_key");
    assert_eq!(to_snake_case("2nd"), "_2nd");
    assert_eq!(to_snake_case("a.b"), "a_b");
    assert_eq!(to_snake_case("content/type"), "content_type");
    // As before: CDDL names.
    assert_eq!(to_snake_case("sensor-reading"), "sensor_reading");
    assert_eq!(to_snake_case("$$ext"), "ext");
}

#[test]
fn pascal_case_of_quoted_keys() {
    assert_eq!(to_pascal_case("odd key"), "OddKey");
    assert_eq!(to_pascal_case("2nd"), "_2nd");
    assert_eq!(to_pascal_case("a.b"), "AB");
    assert_eq!(to_pascal_case("content/type"), "ContentType");
    assert_eq!(to_pascal_case("sensor-reading"), "SensorReading");
    assert_eq!(to_pascal_case("session.Status"), "SessionStatus");
}
