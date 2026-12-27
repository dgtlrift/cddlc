use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// cddlc — CDDL compiler and code generator
///
/// Parses RFC 8610 CDDL schema files and either generates serializers/
/// deserializers for a target language, or validates JSON/CBOR data against
/// the schema.
#[derive(Parser, Debug)]
#[command(name = "cddlc", version = cddlc::build_info::VERSION, long_version = cddlc::build_info::LONG_VERSION, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Generate serialization/deserialization code for a target language
    Generate(GenerateArgs),
    /// Validate JSON/CBOR documents against a CDDL schema
    Validate(ValidateArgs),
    /// Print an example value of a schema type, as JSON, CBOR or diagnostic notation
    Sample(SampleArgs),
    /// Print the schema as basic CDDL, its imports and `;# import` / `;# include`
    /// directives carried out (draft-ietf-cbor-cddl-modules)
    Flatten(FlattenArgs),
}

/// Module directives from the command line (draft-ietf-cbor-cddl-modules §2.7).
#[derive(Args, Debug, Clone, Default)]
pub struct ModuleArgs {
    /// Import a module as `;# import MODULE` does, or `NS=MODULE` as `;# import
    /// MODULE as NS` (repeatable): what the schema and --start refer to, and what
    /// that refers to
    #[arg(long = "import", value_name = "[NS=]MODULE")]
    pub import: Vec<String>,

    /// Include every rule of a module, as `;# include MODULE` does (`NS=MODULE`
    /// for a namespace; repeatable)
    #[arg(long = "include", value_name = "[NS=]MODULE")]
    pub include: Vec<String>,

    /// The root rule: first, so the default type of validate and sample, and
    /// referred to, so --import brings it in
    #[arg(long, value_name = "RULE")]
    pub start: Option<String>,
}

#[derive(Args, Debug)]
pub struct FlattenArgs {
    /// The .cddl files (none with --import or --include)
    #[arg(value_name = "INPUT", required_unless_present_any = ["import", "include"])]
    pub inputs: Vec<PathBuf>,

    /// Write to FILE instead of standard output
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,

    /// Additional search paths for imported .cddl files (repeatable)
    #[arg(long, value_name = "DIR")]
    pub include_dir: Vec<PathBuf>,

    #[command(flatten)]
    pub modules: ModuleArgs,

    /// Print rich parse diagnostics on failure (also enabled by CDDLC_TRACE=1)
    #[arg(long)]
    pub debug_parse: bool,
}

/// A language `cddlc sample --as` writes values in.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleCode {
    Python,
    Csharp,
    Cpp,
    Php,
}

#[derive(Args, Debug)]
pub struct SampleArgs {
    /// CDDL schema entry point (none with --import or --include)
    #[arg(long, value_name = "FILE", required_unless_present_any = ["import", "include"])]
    pub cddl: Option<PathBuf>,

    /// Type to give an example of (defaults to the schema's root rule)
    #[arg(long = "type", value_name = "NAME")]
    pub type_name: Option<String>,

    /// Output format: json, cbor (binary), or diag (CBOR diagnostic notation)
    #[arg(long, value_enum, default_value_t = SampleFormat::Json)]
    pub format: SampleFormat,

    /// Write to FILE instead of standard output
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,

    /// Leave out optional members, and give repeated ones their minimum count
    #[arg(long)]
    pub minimal: bool,

    /// A random value from this seed: any alternative of a choice, optional
    /// members there or not, repeat counts past the minimum, numbers and text
    /// at their edges. The same seed gives the same value
    #[arg(long, value_name = "N")]
    pub seed: Option<u64>,

    /// How many values to write, from seeds N, N+1, ...: a CBOR sequence, or
    /// one per line for json and diag. A value that doesn't validate is left
    /// out, with a warning
    #[arg(long, value_name = "N", default_value_t = 1, requires = "seed")]
    pub count: u64,

    /// Write the values as code that builds them with a language's generated
    /// types, for a reference application's `fill` command: every type's
    /// values (or --type's), from seeds N .. N+count-1 (dgtlrift/cddlc#281)
    #[arg(long = "as", value_enum, value_name = "LANG", requires = "seed")]
    pub as_code: Option<SampleCode>,

    /// Additional search paths for imported .cddl files (repeatable)
    #[arg(long, value_name = "DIR")]
    pub include_dir: Vec<PathBuf>,

    #[command(flatten)]
    pub modules: ModuleArgs,

    /// Print rich parse diagnostics on failure (also enabled by CDDLC_TRACE=1)
    #[arg(long)]
    pub debug_parse: bool,

    /// Verbose output
    #[arg(short, long)]
    pub verbose: bool,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    Json,
    Cbor,
    Diag,
}

#[derive(Args, Debug)]
pub struct GenerateArgs {
    /// One or more .cddl source files (entry points); none with --import or --include
    #[arg(value_name = "INPUT", required_unless_present_any = ["import", "include"])]
    pub inputs: Vec<PathBuf>,

    /// Target language
    #[arg(short, long, value_enum, default_value = "rust")]
    pub lang: Lang,

    /// Output directory for generated files
    #[arg(short, long, default_value = "./generated")]
    pub output: PathBuf,

    /// Serialization format
    #[arg(long, value_enum, default_value = "cbor")]
    pub format: Fmt,

    /// CBOR runtime library
    ///   rust: minicbor | ciborium | cbor4ii
    ///   c:    tinycbor | nanocbor | zcbor
    #[arg(short, long, default_value = "minicbor")]
    pub runtime: String,

    /// Emit deterministic encoding (dCBOR, RFC 8949 §4.2)
    #[arg(long)]
    pub dcbor: bool,

    /// Allocation strategy for generated code
    #[arg(long, value_enum, default_value = "arena")]
    pub alloc: Alloc,

    /// Rust: emit #![no_std] + heapless collections (implies arena/stack)
    #[arg(long)]
    pub no_std: bool,

    /// Maximum nesting depth for decoder
    #[arg(long, default_value = "16")]
    pub depth_limit: usize,

    /// Default capacity for unbounded sequences (e.g. `[* T]`)
    #[arg(long, default_value = "16", value_name = "N")]
    pub max_array: usize,

    /// Default capacity for unbounded strings
    #[arg(long, default_value = "64", value_name = "N")]
    pub max_str: usize,

    /// Namespace / module prefix for emitted symbols
    #[arg(long, value_name = "NS")]
    pub namespace: Option<String>,

    /// Additional search paths for imported .cddl files (repeatable)
    #[arg(long, value_name = "DIR")]
    pub include_dir: Vec<PathBuf>,

    #[command(flatten)]
    pub modules: ModuleArgs,

    /// Print rich parse diagnostics on failure (also enabled by CDDLC_TRACE=1)
    #[arg(long)]
    pub debug_parse: bool,

    /// Generate cross-language interoperability test vectors and harnesses
    #[arg(long)]
    pub interop: bool,

    /// Java: plain Java SE, or Jakarta EE (Bean Validation annotations, and
    /// JSON-B serializers for JSON)
    #[arg(long, value_enum, default_value = "se")]
    pub java_flavor: JavaFlavor,

    /// Comma-separated list of languages for interop harnesses (default: all)
    /// e.g. --interop-langs rust,python,nodejs,go,java,lua,swift
    #[arg(
        long,
        default_value = "rust,c,cpp,csharp,nodejs,python,go,java,lua,php,swift"
    )]
    pub interop_langs: String,

    /// Parse and analyze only — do not write output files
    #[arg(long)]
    pub dry_run: bool,

    /// Leave out each type's and field's CDDL source line (`cddl: <file>:<line>: <text>`)
    /// from its documentation comment
    #[arg(long)]
    pub no_source_comments: bool,

    /// Verbose output (print resolved types, warnings, file paths)
    #[arg(short, long)]
    pub verbose: bool,
}

#[derive(Args, Debug)]
pub struct ValidateArgs {
    /// CDDL schema entry point (none with --import or --include)
    #[arg(long, value_name = "FILE", required_unless_present_any = ["import", "include"])]
    pub cddl: Option<PathBuf>,

    /// Type name to validate against (defaults to the schema's root rule —
    /// the first rule declared in the file)
    #[arg(long = "type", value_name = "NAME")]
    pub type_name: Option<String>,

    /// JSON document(s) to validate (repeatable)
    #[arg(long = "json", value_name = "FILE")]
    pub json: Vec<PathBuf>,

    /// CBOR document(s) to validate (repeatable)
    #[arg(long = "cbor", value_name = "FILE")]
    pub cbor: Vec<PathBuf>,

    /// CBOR diagnostic notation (EDN, RFC 8949 §8) document(s) to validate,
    /// checked as CBOR (repeatable)
    #[arg(long = "edn", visible_alias = "diag", value_name = "FILE")]
    pub edn: Vec<PathBuf>,

    /// CSV file(s) to validate (repeatable): an array of rows, each an array
    /// of text fields (draft-bormann-cbor-cddl-csv)
    #[arg(long = "csv", value_name = "FILE")]
    pub csv: Vec<PathBuf>,

    /// The CSV files' first row is a header: leave it out of the value
    #[arg(long)]
    pub csv_header: bool,

    /// In the CSV files, an unquoted field that's a JSON number is that number
    /// (otherwise every field is text)
    #[arg(long)]
    pub csv_numbers: bool,

    /// Additional search paths for imported .cddl files (repeatable)
    #[arg(long, value_name = "DIR")]
    pub include_dir: Vec<PathBuf>,

    #[command(flatten)]
    pub modules: ModuleArgs,

    /// Print rich parse diagnostics on failure (also enabled by CDDLC_TRACE=1)
    #[arg(long)]
    pub debug_parse: bool,

    /// Verbose output
    #[arg(short, long)]
    pub verbose: bool,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    C,
    Cpp,
    Csharp,
    Nodejs,
    Python,
    Dart,
    Go,
    Java,
    Lua,
    Php,
    Swift,
    Zod,
    JsonSchema,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fmt {
    Cbor,
    Json,
}

/// Java output flavor.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum JavaFlavor {
    /// Plain Java SE.
    Se,
    /// Jakarta EE: Bean Validation annotations, and JSON-B for JSON.
    Ee,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alloc {
    Stack,
    Arena,
    Heap,
}

impl From<Lang> for cddlc_codegen::Language {
    fn from(l: Lang) -> Self {
        match l {
            Lang::Rust => cddlc_codegen::Language::Rust,
            Lang::C => cddlc_codegen::Language::C,
            Lang::Cpp => cddlc_codegen::Language::Cpp,
            Lang::Csharp => cddlc_codegen::Language::CSharp,
            Lang::Nodejs => cddlc_codegen::Language::NodeJs,
            Lang::Python => cddlc_codegen::Language::Python,
            Lang::Dart => cddlc_codegen::Language::Dart,
            Lang::Go => cddlc_codegen::Language::Go,
            Lang::Java => cddlc_codegen::Language::Java,
            Lang::Lua => cddlc_codegen::Language::Lua,
            Lang::Php => cddlc_codegen::Language::Php,
            Lang::Swift => cddlc_codegen::Language::Swift,
            Lang::Zod => cddlc_codegen::Language::Zod,
            Lang::JsonSchema => cddlc_codegen::Language::JsonSchema,
        }
    }
}

impl From<Alloc> for cddlc_codegen::AllocStrategy {
    fn from(a: Alloc) -> Self {
        match a {
            Alloc::Stack => cddlc_codegen::AllocStrategy::Stack,
            Alloc::Arena => cddlc_codegen::AllocStrategy::Arena,
            Alloc::Heap => cddlc_codegen::AllocStrategy::Heap,
        }
    }
}
