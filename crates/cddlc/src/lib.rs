//! cddlc as a library (dgtlrift/cddlc#111): load a CDDL schema (RFC 8610), with
//! its `; @import`s and `;# import` / `;# include` directives, and generate code
//! for it, from a program or a `build.rs`.
//!
//! In a `build.rs`, [`Build`] generates a Rust module into `OUT_DIR` and tells
//! cargo to rerun when any CDDL file it read changes:
//!
//! ```no_run
//! // build.rs
//! fn main() {
//!     cddlc::Build::new()
//!         .file("schema/sensor.cddl")
//!         .generate()
//!         .expect("cddlc");
//! }
//! ```
//!
//! ```ignore
//! // src/lib.rs: the module is named after the first file.
//! mod sensor {
//!     include!(concat!(env!("OUT_DIR"), "/sensor.rs"));
//! }
//! ```
//!
//! The generated module needs `minicbor = { version = "2.3", features = ["derive"] }`
//! (CBOR), or `serde`, `serde_json` and `base64` (JSON), and `heapless` for
//! `no_std`, as the crate `cddlc generate` writes lists them. Other languages work the same way: [`Build::lang`] picks one, and their
//! files are written into the output directory as `cddlc generate` writes them.
//!
//! Without a build script, [`load`] gives a schema's IR and [`generate`] the files
//! for it, in memory.
//!
//! Each language's backend is a Cargo feature (`rust`, `c`, `cpp`, `csharp`,
//! `nodejs`, `python`, `dart`, `go`, `java`, `lua`, `php`, `swift`, and `schema`
//! for JSON Schema and Zod; dgtlrift/cddlc#333). The defaults, `cli` and
//! `all-languages`, give the command and every language; a `build.rs` that
//! generates Rust only takes `default-features = false, features = ["rust"]`.
//! A language whose feature is off is an error from [`generate`], naming the
//! feature ([`feature`]).

use std::fmt;
use std::path::{Path, PathBuf};

pub use cddlc_codegen::{
    AllocStrategy, CodegenOptions, Format, GeneratedFile, JavaFlavor, Language,
};
pub use cddlc_ir::IrModule;

#[doc(hidden)]
pub mod build_info;
pub mod loader;
mod rfc_modules;

/// Why loading or generating failed, as `cddlc` would report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    fn new(e: impl fmt::Display) -> Self {
        Error(e.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A schema loaded and lowered to IR.
#[derive(Debug, Clone)]
pub struct Loaded {
    /// The schema's types.
    pub module: IrModule,
    /// What loading and lowering warned about.
    pub warnings: Vec<String>,
    /// Every CDDL file read: the inputs and what they import or include.
    pub sources: Vec<PathBuf>,
}

/// Loads `inputs` (merged, in order: the first file's first rule is the root)
/// with what they import, and lowers them. `include_dirs` are searched for
/// imports after each importing file's directory, before `CDDL_INCLUDE_PATH`.
pub fn load(inputs: &[impl AsRef<Path>], include_dirs: &[PathBuf]) -> Result<Loaded, Error> {
    load_with(inputs, include_dirs, &CodegenOptions::default())
}

fn load_with(
    inputs: &[impl AsRef<Path>],
    include_dirs: &[PathBuf],
    opts: &CodegenOptions,
) -> Result<Loaded, Error> {
    let load_opts = LoadOptions {
        include_dirs: include_dirs.to_vec(),
        ..LoadOptions::default()
    };
    let (module, mut warnings, sources) = load_rules(inputs, &load_opts)?;
    let lowered = cddlc_ir::lower(&module, opts.max_array, opts.max_str).map_err(Error::new)?;
    warnings.extend(lowered.warnings.iter().map(|w| w.to_string()));
    Ok(Loaded {
        module: lowered.module,
        warnings,
        sources,
    })
}

pub use loader::LoadOptions;

/// A schema's rules with its `; @import`s and `;# import` / `;# include`
/// directives carried out, before lowering: `inputs` merged in order, the
/// first one taking `opts`' directives; with no inputs, those directives
/// alone (draft-ietf-cbor-cddl-modules §2.7). With `opts.start`, that rule
/// comes first, as the root. Also the warnings, and every file read.
pub fn load_rules(
    inputs: &[impl AsRef<Path>],
    opts: &LoadOptions,
) -> Result<(cddlc_parser::CddlModule, Vec<String>, Vec<PathBuf>), Error> {
    if inputs.is_empty() && opts.directives.is_empty() {
        return Err(Error::new("no CDDL input"));
    }
    let mut rules = Vec::new();
    let mut pragmas = Vec::new();
    let mut warnings = Vec::new();
    let mut sources = Vec::new();
    let mut primary = PathBuf::from("module.cddl");
    let entries: Vec<Option<&Path>> = if inputs.is_empty() {
        vec![None]
    } else {
        inputs.iter().map(|p| Some(p.as_ref())).collect()
    };
    for (i, input) in entries.into_iter().enumerate() {
        // The command line's directives and start rule go with the first.
        let these = if i == 0 {
            opts.clone()
        } else {
            LoadOptions {
                directives: vec![],
                start: None,
                ..opts.clone()
            }
        };
        let loaded = loader::load_with(input, &these).map_err(Error::new)?;
        warnings.extend(loaded.warnings.iter().map(|w| w.to_string()));
        for s in loaded.sources {
            if !sources.contains(&s) {
                sources.push(s);
            }
        }
        if i == 0 {
            primary = loaded.module.source_path.clone();
            // With no file, the module is named after the first directive's
            // module (`--import cose=rfc9052` gives `rfc9052`), not after
            // the loader's `<command line>`, which no file or package name
            // can hold on Windows (dgtlrift/cddlc#215).
            if input.is_none() {
                if let Some(d) = opts.directives.first() {
                    let stem = Path::new(&d.module)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "module".into());
                    primary = primary.with_file_name(format!("{stem}.cddl"));
                }
            }
            pragmas = loaded.module.file_pragmas;
        } else {
            pragmas.extend(
                loaded
                    .module
                    .file_pragmas
                    .into_iter()
                    .filter(|p| p.keyword == "import"),
            );
        }
        rules.extend(loaded.module.rules);
    }
    if let Some(start) = &opts.start {
        let at = rules
            .iter()
            .position(|r| {
                r.node.name.node.0.as_str() == start
                    && !matches!(
                        r.node.kind,
                        cddlc_parser::RuleKind::Type { extend: true, .. }
                            | cddlc_parser::RuleKind::Group { extend: true, .. }
                    )
            })
            .ok_or_else(|| Error::new(format!("the start rule '{start}' isn't defined")))?;
        let root = rules.remove(at);
        rules.insert(0, root);
    }
    Ok((
        cddlc_parser::CddlModule {
            source_path: primary,
            file_pragmas: pragmas,
            rules,
        },
        warnings,
        sources,
    ))
}

/// A directive the command line gives (`--import cose=rfc9052`): `kind` is
/// `import` or `include`, `spec` a module name, `NS=` before it for a
/// namespace (draft-ietf-cbor-cddl-modules §2.7).
pub fn directive(kind: &str, spec: &str) -> Result<cddlc_parser::modules::Directive, Error> {
    let (ns, module) = match spec.split_once('=') {
        Some((ns, m)) => (Some(ns), m),
        None => (None, spec),
    };
    let text = match ns {
        Some(ns) => format!(";# {kind} {module} as {ns}"),
        None => format!(";# {kind} {module}"),
    };
    let mut ds = cddlc_parser::modules::directives(&text)
        .map_err(|e| Error::new(format!("--{kind} {spec}: {e}")))?;
    match ds.pop() {
        Some(d) if ds.is_empty() => Ok(d),
        _ => Err(Error::new(format!("--{kind} {spec}: expected [NS=]MODULE"))),
    }
}

/// The rules as basic CDDL, as `cddlc flatten` prints them.
pub fn flatten(module: &cddlc_parser::CddlModule) -> String {
    cddlc_parser::print::rules(module.rules.iter().map(|r| &r.node))
}

/// The files `opts.lang`'s backend generates for `module`, as `cddlc generate`
/// writes them (paths relative to the output directory).
pub fn generate(module: &IrModule, opts: &CodegenOptions) -> Result<Vec<GeneratedFile>, Error> {
    #[allow(unused_imports)]
    use cddlc_codegen::Backend;
    #[allow(dead_code)]
    fn files<E: fmt::Display>(
        out: Result<cddlc_codegen::CodegenOutput, E>,
    ) -> Result<Vec<GeneratedFile>, Error> {
        out.map(|o| o.files).map_err(Error::new)
    }
    let _ = module;
    #[allow(unreachable_patterns)]
    match opts.lang {
        #[cfg(feature = "rust")]
        Language::Rust => files(backend_rust::RustBackend.generate(module, opts)),
        #[cfg(feature = "c")]
        Language::C => files(backend_c::CBackend.generate(module, opts)),
        #[cfg(feature = "cpp")]
        Language::Cpp => files(backend_cpp::CppBackend.generate(module, opts)),
        #[cfg(feature = "csharp")]
        Language::CSharp => files(backend_csharp::CSharpBackend.generate(module, opts)),
        #[cfg(feature = "nodejs")]
        Language::NodeJs => files(backend_nodejs::NodeJsBackend.generate(module, opts)),
        #[cfg(feature = "python")]
        Language::Python => files(backend_python::PythonBackend.generate(module, opts)),
        #[cfg(feature = "dart")]
        Language::Dart => files(backend_dart::DartBackend.generate(module, opts)),
        #[cfg(feature = "go")]
        Language::Go => files(backend_go::GoBackend.generate(module, opts)),
        #[cfg(feature = "java")]
        Language::Java => files(backend_java::JavaBackend.generate(module, opts)),
        #[cfg(feature = "lua")]
        Language::Lua => files(backend_lua::LuaBackend.generate(module, opts)),
        #[cfg(feature = "php")]
        Language::Php => files(backend_php::PhpBackend.generate(module, opts)),
        #[cfg(feature = "swift")]
        Language::Swift => files(backend_swift::SwiftBackend.generate(module, opts)),
        #[cfg(feature = "schema")]
        Language::Zod => files(backend_schema::ZodBackend.generate(module, opts)),
        #[cfg(feature = "schema")]
        Language::JsonSchema => files(backend_schema::JsonSchemaBackend.generate(module, opts)),
        lang => Err(Error::new(format!(
            "cddlc was built without the `{}` feature, which {lang:?} needs (dgtlrift/cddlc#333)",
            feature(lang)
        ))),
    }
}

/// The Cargo feature that a language's backend is behind (dgtlrift/cddlc#333).
pub fn feature(lang: Language) -> &'static str {
    match lang {
        Language::Rust => "rust",
        Language::C => "c",
        Language::Cpp => "cpp",
        Language::CSharp => "csharp",
        Language::NodeJs => "nodejs",
        Language::Python => "python",
        Language::Dart => "dart",
        Language::Go => "go",
        Language::Java => "java",
        Language::Lua => "lua",
        Language::Php => "php",
        Language::Swift => "swift",
        Language::Zod => "schema",
        Language::JsonSchema => "schema",
    }
}

/// Generates code from a `build.rs`: see the [crate] docs.
///
/// For Rust (the default) it writes one module, `<name>.rs`, where `<name>` is
/// the first file's stem (`sensor.cddl` → `sensor.rs`, `-` as `_`), for
/// `include!`. For other languages it writes what `cddlc generate` would. It
/// prints `cargo:rerun-if-changed` for every CDDL file read, and each warning
/// as a `cargo:warning`.
#[derive(Debug, Clone)]
pub struct Build {
    files: Vec<PathBuf>,
    include_dirs: Vec<PathBuf>,
    out_dir: Option<PathBuf>,
    opts: CodegenOptions,
    cargo: bool,
}

impl Default for Build {
    fn default() -> Self {
        Self::new()
    }
}

impl Build {
    /// Rust, CBOR, with cddlc's defaults.
    pub fn new() -> Self {
        Build {
            files: Vec::new(),
            include_dirs: Vec::new(),
            out_dir: None,
            opts: CodegenOptions::default(),
            cargo: true,
        }
    }

    /// Adds a CDDL file. Several are merged, in order.
    pub fn file(mut self, path: impl AsRef<Path>) -> Self {
        self.files.push(path.as_ref().to_owned());
        self
    }

    /// Adds a directory to look for imported modules in.
    pub fn include_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.include_dirs.push(dir.as_ref().to_owned());
        self
    }

    /// The language to generate (default Rust).
    pub fn lang(mut self, lang: Language) -> Self {
        self.opts.lang = lang;
        self
    }

    /// CBOR (the default) or JSON.
    pub fn format(mut self, format: Format) -> Self {
        self.opts.format = format;
        self
    }

    /// Rust: `no_std`, without a heap (`--no-std`).
    pub fn no_std(mut self, yes: bool) -> Self {
        self.opts.no_std = yes;
        self
    }

    /// Any other option, as `cddlc generate`'s flags set them.
    pub fn options(mut self, f: impl FnOnce(&mut CodegenOptions)) -> Self {
        f(&mut self.opts);
        self
    }

    /// Where to write (default `OUT_DIR`).
    pub fn out_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.out_dir = Some(dir.as_ref().to_owned());
        self
    }

    /// Whether to print `cargo:` lines (default yes; off outside a build script).
    pub fn cargo_metadata(mut self, yes: bool) -> Self {
        self.cargo = yes;
        self
    }

    /// Loads, generates and writes; returns the files written.
    pub fn generate(self) -> Result<Vec<PathBuf>, Error> {
        let out_dir = match &self.out_dir {
            Some(d) => d.clone(),
            None => std::env::var_os("OUT_DIR")
                .map(PathBuf::from)
                .ok_or_else(|| {
                    Error::new("OUT_DIR isn't set: call out_dir() outside a build script")
                })?,
        };
        if self.cargo {
            println!("cargo:rerun-if-env-changed=CDDL_INCLUDE_PATH");
        }
        let loaded = load_with(&self.files, &self.include_dirs, &self.opts);
        if self.cargo {
            // Rerun when an input changes, even one that failed to load.
            for f in &self.files {
                println!("cargo:rerun-if-changed={}", f.display());
            }
        }
        let loaded = loaded?;
        if self.cargo {
            for s in &loaded.sources {
                println!("cargo:rerun-if-changed={}", s.display());
            }
            for w in &loaded.warnings {
                println!("cargo:warning=cddlc: {}", w.replace('\n', " "));
            }
        }
        let mut opts = self.opts.clone();
        opts.provenance = build_info::provenance(&self.files);
        opts.boilerplate = build_info::boilerplate(&self.files);
        let files = generate(&loaded.module, &opts)?;

        let mut written = Vec::new();
        let write = |path: PathBuf, content: &str| -> Result<PathBuf, Error> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| Error::new(format!("{}: {e}", parent.display())))?;
            }
            std::fs::write(&path, content)
                .map_err(|e| Error::new(format!("{}: {e}", path.display())))?;
            Ok(path)
        };
        if opts.lang == Language::Rust {
            let lib = files
                .iter()
                .find(|f| f.path.ends_with("src/lib.rs"))
                .ok_or_else(|| Error::new("the Rust backend wrote no src/lib.rs"))?;
            let name = self.files[0]
                .file_stem()
                .map(|s| s.to_string_lossy().replace('-', "_"))
                .unwrap_or_else(|| "schema".into());
            written.push(write(
                out_dir.join(format!("{name}.rs")),
                &rust_module(&lib.content, opts.no_std),
            )?);
        } else {
            for f in &files {
                written.push(write(out_dir.join(&f.path), &f.content)?);
            }
        }
        Ok(written)
    }
}

/// A generated crate's `lib.rs` as a module to `include!`: no inner attributes,
/// and its own features settled as `no_std` says, so the including crate
/// needn't declare them (dgtlrift/cddlc#375): `no-std` on with `no_std`, and
/// `alloc` (the decode errors) on without it, as `no_std` means no heap.
pub fn rust_module(lib_rs: &str, no_std: bool) -> String {
    let (no_std_cfg, alloc_cfg) = if no_std {
        ("all()", "any()")
    } else {
        ("any()", "all()")
    };
    let mut out = String::with_capacity(lib_rs.len());
    for line in lib_rs.lines() {
        if line.trim_start().starts_with("#![") {
            continue;
        }
        out.push_str(
            &line
                .replace("feature = \"no-std\"", no_std_cfg)
                .replace("feature = \"alloc\"", alloc_cfg),
        );
        out.push('\n');
    }
    out
}
