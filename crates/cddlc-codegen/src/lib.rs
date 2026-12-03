//! # cddlc-codegen
//!
//! Backend trait and shared emit utilities for `cddlc`.

pub mod backend;
pub mod describe;
pub mod emit;
pub mod regexp;
pub mod strings;

#[rustfmt::skip]
pub use backend::{
    AllocStrategy,
    Backend,
    cddl_boilerplate,
    CodegenError,
    CodegenOptions,
    CodegenOutput,
    comment_lines,
    CommentStyle,
    Format,
    GENERATED,
    GeneratedFile,
    header_comment,
    header_json,
    header_lines,
    header_text,
    JavaFlavor,
    Language,
};
#[rustfmt::skip]
pub use describe::{
    cddl_literal_text, cddl_type_text, cddl_variant_text, constraint_description, path_step,
};
pub use emit::{
    bits_mask_bytes, bits_mask_u64, c_reserved_renames, capacity_value, check_rest_keys,
    constraint_to_c_check, constraint_to_cpp_check, constraint_to_rust_check, cpp_ident,
    cpp_reserved_renames, csharp_reserved_renames, csharp_variant_name, dart_reserved_renames,
    dcbor_key_order, default_is_encodable, emit_doc_lines, enum_variant_text, field_key_json,
    has_int_keys, inline_decl_order, is_indirect, literal_to_c, literal_to_rust,
    map_with_non_text_rest, module_uses_any, module_uses_bits, primitive_to_c, primitive_to_rust,
    python_field_ident, record_optionals_before, record_repeated, rename_types, repeat_bounds,
    reserved_renames, rest_keys_are_text, rust_field_ident, rust_reserved_renames, same_map_shape,
    to_pascal_case, to_screaming_snake, to_snake_case, with_source_docs, DocStyle, IndentWriter,
};
pub use regexp::{constrained_sample, regexp_sample, SampleValue};
pub use strings::{java_comment_safe, string_literal, StringSyntax};
