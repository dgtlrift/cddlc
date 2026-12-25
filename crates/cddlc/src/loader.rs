/// Import resolution for cddlc.
///
/// Follows `@import "path"` pragmas recursively, detecting cycles, and
/// merges all rules into a single `CddlModule` for IR lowering. Also carries
/// out the module structure directives of draft-ietf-cbor-cddl-modules,
/// `;# import` and `;# include` (dgtlrift/cddlc#112).
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use cddlc_parser::{
    format_parse_diagnostic, parse_cddl, parse_cddl_debug, CddlModule, ParseWarning, PragmaValue,
    Rule, Spanned,
};

/// Error from import resolution.
#[derive(Debug)]
pub enum LoadError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse(cddlc_parser::ParseError),
    Cycle {
        cycle: Vec<String>,
    },
    /// A `;# import` / `;# include` directive that can't be carried out.
    Directive {
        path: PathBuf,
        message: String,
    },
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Io { path, source } => {
                write!(f, "I/O error reading '{}': {}", path.display(), source)
            }
            LoadError::Parse(e) => write!(f, "{e}"),
            LoadError::Cycle { cycle } => write!(f, "import cycle: {}", cycle.join(" → ")),
            LoadError::Directive { path, message } => {
                write!(f, "{}: {message}", path.display())
            }
        }
    }
}

impl From<cddlc_parser::ParseError> for LoadError {
    fn from(e: cddlc_parser::ParseError) -> Self {
        LoadError::Parse(e)
    }
}

/// Result of loading an entry-point file and all its transitive imports.
pub struct LoadedModule {
    /// Merged module — all rules from all files, entry-point pragmas preserved.
    pub module: CddlModule,
    /// All warnings collected during parsing.
    pub warnings: Vec<ParseWarning>,
    /// Every file read, the entry point first (built-in modules aren't files).
    pub sources: Vec<PathBuf>,
}

/// Load `entry_path` and all transitive `@import` dependencies.
///
/// `include_dirs` are additional search paths tried when an import path
/// can't be resolved relative to the importing file.
pub fn load(
    entry_path: &Path,
    include_dirs: &[PathBuf],
    verbose: bool,
    debug_parse: bool,
) -> Result<LoadedModule, LoadError> {
    load_with(
        Some(entry_path),
        &LoadOptions {
            include_dirs: include_dirs.to_vec(),
            verbose,
            debug_parse,
            ..LoadOptions::default()
        },
    )
}

/// How [`load_with`] loads: where to look, and what the command line adds
/// to the entry module (draft-ietf-cbor-cddl-modules §2.7).
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    pub include_dirs: Vec<PathBuf>,
    pub verbose: bool,
    pub debug_parse: bool,
    /// Directives carried out as if the entry module ended with them
    /// (`--import cose=rfc9052` is `;# import rfc9052 as cose`).
    pub directives: Vec<cddlc_parser::modules::Directive>,
    /// The root rule (`--start`): an `import` brings in what it refers to,
    /// as it does for the module's own rules.
    pub start: Option<String>,
}

/// Loads the module `entry` with its imports and directives, and those of
/// `opts`. With no `entry`, the module is only `opts`' directives, in the
/// current directory.
pub fn load_with(entry: Option<&Path>, opts: &LoadOptions) -> Result<LoadedModule, LoadError> {
    let mut loader = Loader {
        include_dirs: &opts.include_dirs,
        modules: HashMap::new(),
        seen: HashSet::new(),
        stack: Vec::new(),
        warnings: Vec::new(),
        verbose: opts.verbose,
        debug_parse: opts.debug_parse,
        read: Vec::new(),
        entry_directives: opts.directives.clone(),
        entry_refs: opts.start.iter().cloned().collect(),
    };

    let mut loaded = match entry {
        Some(entry_path) => {
            let canonical = entry_path.canonicalize().map_err(|e| LoadError::Io {
                path: entry_path.to_owned(),
                source: e,
            })?;
            loader.load_file(&canonical)?
        }
        None => {
            let here = std::env::current_dir().map_err(|e| LoadError::Io {
                path: PathBuf::from("."),
                source: e,
            })?;
            loader.load_source(&here.join("<command line>"), "")?
        }
    };
    loaded.sources = loader.read;
    Ok(loaded)
}

// ── Internal loader ───────────────────────────────────────────────────────────

struct Loader<'a> {
    include_dirs: &'a [PathBuf],
    /// Each module a directive has loaded: its rules, with those its own
    /// directives brought in.
    modules: HashMap<PathBuf, Vec<Spanned<Rule>>>,
    seen: HashSet<PathBuf>,
    stack: Vec<PathBuf>,
    warnings: Vec<ParseWarning>,
    verbose: bool,
    debug_parse: bool,
    /// The files read, in order.
    read: Vec<PathBuf>,
    /// The command line's directives and references, for the entry module
    /// only (taken by the first module loaded).
    entry_directives: Vec<cddlc_parser::modules::Directive>,
    entry_refs: Vec<String>,
}

impl<'a> Loader<'a> {
    fn load_file(&mut self, canonical: &Path) -> Result<LoadedModule, LoadError> {
        // Cycle detection
        if self.stack.contains(&canonical.to_path_buf()) {
            let mut cycle: Vec<String> =
                self.stack.iter().map(|p| p.display().to_string()).collect();
            cycle.push(canonical.display().to_string());
            return Err(LoadError::Cycle { cycle });
        }

        // Already loaded — return empty module (rules de-duped at merge)
        if self.seen.contains(canonical) {
            return Ok(LoadedModule {
                module: empty_module(canonical),
                warnings: vec![],
                sources: vec![],
            });
        }

        if self.verbose {
            eprintln!("  loading: {}", canonical.display());
        }

        // Read and parse
        let src = std::fs::read_to_string(canonical).map_err(|e| LoadError::Io {
            path: canonical.to_owned(),
            source: e,
        })?;
        if !self.read.iter().any(|p| p == canonical) {
            self.read.push(canonical.to_owned());
        }
        self.load_source(canonical, &src)
    }

    /// Parses a module's source and carries out its `@import`s and `;#`
    /// directives. `canonical` names it: its path, or `<cddlc>/rfcNNNN.cddl`
    /// for a built-in module.
    fn load_source(&mut self, canonical: &Path, src: &str) -> Result<LoadedModule, LoadError> {
        let src = src.to_owned();

        let result = if self.debug_parse {
            parse_cddl_debug(&src, canonical.to_owned())
        } else {
            parse_cddl(&src, canonical.to_owned())
        }
        .map_err(|e| {
            // On debug_parse the diagnostic was already printed; on normal
            // mode print a compact version here
            if !self.debug_parse {
                eprintln!(
                    "{}",
                    format_parse_diagnostic(&src, &canonical.to_owned(), &e)
                );
            }
            LoadError::Parse(e)
        })?;
        self.warnings.extend(result.warnings);
        let module = result.value;

        self.stack.push(canonical.to_path_buf());

        // Resolve and load imports
        let mut all_rules: Vec<Spanned<Rule>> = Vec::new();
        let file_pragmas = module.file_pragmas.clone();

        for pragma in &module.file_pragmas {
            if let PragmaValue::Import(import_path) = &pragma.value {
                let resolved = self.resolve_import(import_path, canonical)?;
                let imported = self.load_file(&resolved)?;
                // Prepend imported rules (so dependencies appear first)
                all_rules.extend(imported.module.rules);
            }
        }

        // Then this file's own rules
        let own = module.rules;
        all_rules.extend(own.iter().cloned());

        // The module structure directives (dgtlrift/cddlc#112): their rules
        // after the module's own, so its first rule is still the root.
        let mut directives =
            cddlc_parser::modules::directives(&src).map_err(|message| LoadError::Directive {
                path: canonical.to_owned(),
                message,
            })?;
        // The command line's, for the entry module (the first loaded).
        let entry = self.stack.len() == 1;
        let extra_refs = if entry {
            directives.append(&mut self.entry_directives);
            std::mem::take(&mut self.entry_refs)
        } else {
            vec![]
        };
        for d in &directives {
            let (key, found) = self.find_module(&d.module, canonical)?;
            let rules = self.module_rules(&key, found)?;
            let selected =
                select(d, &rules, &own, &extra_refs).map_err(|message| LoadError::Directive {
                    path: canonical.to_owned(),
                    message: format!("line {}: {message}", d.line),
                })?;
            for r in selected {
                // The same rule, brought in by two directives, once.
                if !all_rules.iter().any(|x| x.node == r.node) {
                    all_rules.push(r);
                }
            }
        }

        self.stack.pop();
        self.seen.insert(canonical.to_path_buf());

        Ok(LoadedModule {
            module: CddlModule {
                source_path: canonical.to_owned(),
                file_pragmas,
                rules: all_rules,
            },
            warnings: std::mem::take(&mut self.warnings),
            sources: vec![],
        })
    }

    /// Finds a directive's module (`rfc9052`): beside the importing file,
    /// then in each `--include-dir`, then in each directory of
    /// `CDDL_INCLUDE_PATH` (separated as PATH is, by `:`, or `;` on Windows;
    /// an empty entry is the built-in collection of RFC modules; the default
    /// is `.:`, `.;` on Windows), as `<name>` or
    /// `<name>.cddl`. Its key, and its source when it's built in.
    fn find_module(
        &self,
        name: &str,
        from_file: &Path,
    ) -> Result<(PathBuf, Option<&'static str>), LoadError> {
        // Separated as PATH is: `:`, and `;` on Windows, where a directory can
        // hold a `:` (`C:\lib`; dgtlrift/cddlc#215).
        let default = if cfg!(windows) { ".;" } else { ".:" };
        let env = std::env::var_os("CDDL_INCLUDE_PATH").unwrap_or_else(|| default.into());
        let mut dirs: Vec<Option<PathBuf>> = Vec::new();
        if let Some(parent) = from_file.parent() {
            if !parent.as_os_str().is_empty() && !parent.starts_with("<cddlc>") {
                dirs.push(Some(parent.to_owned()));
            }
        }
        dirs.extend(self.include_dirs.iter().cloned().map(Some));
        dirs.extend(std::env::split_paths(&env).map(|d| (!d.as_os_str().is_empty()).then_some(d)));
        for dir in dirs {
            match dir {
                Some(dir) => {
                    for file in [name.to_owned(), format!("{name}.cddl")] {
                        let candidate = dir.join(&file);
                        if candidate.is_file() {
                            let key = candidate.canonicalize().map_err(|e| LoadError::Io {
                                path: candidate,
                                source: e,
                            })?;
                            return Ok((key, None));
                        }
                    }
                }
                None => {
                    if let Some(src) = crate::rfc_modules::get(name) {
                        let key = PathBuf::from(format!(
                            "<cddlc>/{}.cddl",
                            name.trim_end_matches(".cddl")
                        ));
                        return Ok((key, Some(src)));
                    }
                }
            }
        }
        Err(LoadError::Directive {
            path: from_file.to_owned(),
            message: format!(
                "cannot find module '{name}' (beside it, in --include-dir, or in CDDL_INCLUDE_PATH, \
                 whose default `.:` (`.;` on Windows) also searches the built-in RFC modules: {})",
                crate::rfc_modules::names().collect::<Vec<_>>().join(", ")
            ),
        })
    }

    /// A module's rules, loaded once.
    fn module_rules(
        &mut self,
        key: &Path,
        builtin: Option<&'static str>,
    ) -> Result<Vec<Spanned<Rule>>, LoadError> {
        if let Some(rules) = self.modules.get(key) {
            return Ok(rules.clone());
        }
        if self.stack.contains(&key.to_path_buf()) {
            let mut cycle: Vec<String> =
                self.stack.iter().map(|p| p.display().to_string()).collect();
            cycle.push(key.display().to_string());
            return Err(LoadError::Cycle { cycle });
        }
        let saved = std::mem::take(&mut self.warnings);
        let loaded = match builtin {
            Some(src) => self.load_source(key, src)?,
            None => {
                // Loaded afresh, though an `@import` may have read it already.
                self.seen.remove(key);
                self.load_file(key)?
            }
        };
        self.warnings = saved;
        self.warnings.extend(loaded.warnings);
        self.modules
            .insert(key.to_owned(), loaded.module.rules.clone());
        Ok(loaded.module.rules)
    }

    fn resolve_import(&self, import_path: &str, from_file: &Path) -> Result<PathBuf, LoadError> {
        // Try relative to the importing file's directory first
        if let Some(parent) = from_file.parent() {
            let candidate = parent.join(import_path);
            if candidate.exists() {
                return candidate.canonicalize().map_err(|e| LoadError::Io {
                    path: candidate,
                    source: e,
                });
            }
        }

        // Try each --include-dir in order
        for dir in self.include_dirs {
            let candidate = dir.join(import_path);
            if candidate.exists() {
                return candidate.canonicalize().map_err(|e| LoadError::Io {
                    path: candidate,
                    source: e,
                });
            }
        }

        Err(LoadError::Io {
            path: PathBuf::from(import_path),
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("cannot find imported file '{import_path}'"),
            ),
        })
    }
}

fn empty_module(path: &Path) -> CddlModule {
    CddlModule {
        source_path: path.to_owned(),
        file_pragmas: vec![],
        rules: vec![],
    }
}

// ── Module structure directives ───────────────────────────────────────────────

fn rule_name(r: &Spanned<Rule>) -> &str {
    r.node.name.node.0.as_str()
}

/// The rules a directive brings in from its module's `rules`, renamed into
/// its namespace (dgtlrift/cddlc#112). `own` are the importing module's own
/// rules, whose references an `import` without a `from` clause follows, as
/// it does `extra_refs` (the command line's `--start`).
fn select(
    d: &cddlc_parser::modules::Directive,
    rules: &[Spanned<Rule>],
    own: &[Spanned<Rule>],
    extra_refs: &[String],
) -> Result<Vec<Spanned<Rule>>, String> {
    use cddlc_parser::modules::{references, rename_references, DirectiveKind};

    let defined: HashSet<&str> = rules.iter().map(rule_name).collect();
    let prefix = d.namespace.as_ref().map(|ns| format!("{ns}."));
    // A name as written, without the namespace's prefix.
    let bare = |n: &str| -> String {
        match &prefix {
            Some(p) => n.strip_prefix(p.as_str()).unwrap_or(n).to_owned(),
            None => n.to_owned(),
        }
    };
    let all = || defined.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let wanted: Vec<String> = match &d.names {
        Some(names) if names.iter().any(|n| n == "*") => all(),
        Some(names) => {
            let mut out = Vec::new();
            for n in names {
                let b = bare(n);
                if !defined.contains(b.as_str()) {
                    return Err(format!("module '{}' has no rule '{b}'", d.module));
                }
                out.push(b);
            }
            out
        }
        None if d.kind == DirectiveKind::Include => all(),
        // An import brings in what the importing module refers to and
        // doesn't define: with a namespace, the names with its prefix.
        None => {
            let own_names: HashSet<&str> = own.iter().map(rule_name).collect();
            let mut out = Vec::new();
            let refs = own
                .iter()
                .flat_map(|r| references(&r.node).into_iter().map(|s| s.to_string()))
                .chain(extra_refs.iter().cloned());
            for n in refs {
                let b = match &prefix {
                    Some(p) => match n.strip_prefix(p.as_str()) {
                        Some(b) => b.to_owned(),
                        None => continue,
                    },
                    None if own_names.contains(n.as_str()) => continue,
                    None => n.to_string(),
                };
                if defined.contains(b.as_str()) && !out.contains(&b) {
                    out.push(b);
                }
            }
            out
        }
    };
    // An import, and an include of the whole module, take the rules those
    // refer to as well, transitively; an include of named rules takes just
    // those.
    let mut take: HashSet<String> = wanted.iter().cloned().collect();
    if d.kind == DirectiveKind::Import {
        let mut work = wanted.clone();
        while let Some(n) = work.pop() {
            for r in rules.iter().filter(|r| rule_name(r) == n) {
                for m in references(&r.node) {
                    if defined.contains(m.as_str()) && take.insert(m.to_string()) {
                        work.push(m.to_string());
                    }
                }
            }
        }
    }
    let mut out: Vec<Spanned<Rule>> = rules
        .iter()
        .filter(|r| take.contains(rule_name(r)))
        .cloned()
        .collect();
    if let Some(p) = &prefix {
        for r in &mut out {
            let name = format!("{p}{}", rule_name(r));
            r.node.name.node.0 = name.into();
            rename_references(&mut r.node, &mut |n| {
                defined
                    .contains(n.as_str())
                    .then(|| format!("{p}{n}").into())
            });
        }
        // `import <rule> from <module> as <ns>`, the rule named without the
        // prefix: it's also there by its own name, as the namespaced one.
        if d.kind == DirectiveKind::Import {
            for n in d.names.iter().flatten() {
                if n != "*" && !n.starts_with(p.as_str()) {
                    out.push(alias(n, &format!("{p}{n}")));
                }
            }
        }
    }
    Ok(out)
}

/// `name = target`.
fn alias(name: &str, target: &str) -> Spanned<Rule> {
    use cddlc_parser::{Ident, RuleKind, Span, Type, Type1, Type2};
    fn sp<T>(x: T) -> Spanned<T> {
        Spanned::new(x, Span::new(0, 0))
    }
    sp(Rule {
        pragmas: vec![],
        doc: None,
        source: None,
        name: sp(Ident::new(name)),
        generic_params: vec![],
        kind: RuleKind::Type {
            ty: sp(Type::single(sp(Type1 {
                base: sp(Type2::Typename {
                    name: sp(Ident::new(target)),
                    args: vec![],
                }),
                ops: vec![],
            }))),
            extend: false,
        },
    })
}
