# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
From 1.1.0 on, release-plz writes this file from the conventional commit messages.

## [Unreleased]

## [1.4.1](https://github.com/dgtlrift/cddlc/compare/v1.4.0...v1.4.1) - 2026-12-04

### Fixed

- a map with no members compiles in Node.js and Dart

## [1.4.0](https://github.com/dgtlrift/cddlc/compare/v1.3.0...v1.4.0) - 2026-12-03

### Added

- cddlc flatten, and --import / --include / --start (modules draft §2.7)
- the rest of RFC 9682 and RFC 9165, and the bugs they found
- crates.io packages, and cddlc as a library for build.rs
- Node.js reference application; Go and Node.js decode errors say where and why
- *(ci)* formatters leave generated code as it is, and CI checks it

### Fixed

- every reference app reports a decode error at the same place
- Java and Node.js keep a choice's edge values (fuzz findings)
- *(zod)* the sample tests run on Node 22
- *(scripts)* schema-fuzz and refapp-matrix use --python for cbor2

### Other

- no unused dependencies under Rust 1.100

## [1.3.0](https://github.com/dgtlrift/cddlc/compare/v1.2.0...v1.3.0) - 2026-12-03

### Added

- ;# import and ;# include (draft-ietf-cbor-cddl-modules)
- JSON Schema and Zod output
- tag numbers given as a type (#6.<type>(...), RFC 9682)
- *(interop)* Go and Java reference applications
- *(php)* interop harness, reference application and decode errors
- PHP backend
- schema-fuzz shrinks a failing value to the smallest that fails
- the serializer first in C++: random values built with its types
- the serializer first in C#: random values built with its classes
- the serializer first: Python builds random values with its own classes
- scripts/schema-fuzz.py tests any schema with random values
- a batch command in the C++, C# and Python reference apps
- cddlc sample --seed and --count give random values
- C++ decode errors say where and why
- C# decode errors say where and why
- Python decode errors say where and why
- reference applications for C++, C# and Python, and an interop matrix
- C# generates a packable library, a test project and a solution
- C# checks .regexp; JSON checks member constraints
- C++ checks .regexp with std::regex; JSON checks member constraints
- `any` holds the CborValue in Dart; any.cddl for every backend
- `any` holds the item in Lua
- `any` holds the decoded value in Node
- `any` holds the raw value in Java
- `any` holds the decoded value in Python
- `any` holds the encoded data item in Go
- `any` holds the encoded data item in C#
- `any` holds the encoded data item in C++
- `any` holds the encoded data item in C
- `any` holds the encoded data item in Rust
- recursive types in Go
- recursive types in C++
- recursive types in C
- test-all.sh shares groups with other machines over ssh
- scripts/test-all.sh runs every language's tests in parallel
- a record can have one repeated member
- a map's other entries can have integer or choice keys
- a record's optional members can come before required ones
- *(codegen)* arrays of a repeated group in Node, Go, Java, Lua, Dart and JSON output
- *(csharp,python)* arrays of a repeated group, members inline
- *(rust,c,cpp)* arrays of a repeated group, members inline
- *(ir,validate)* arrays of a repeated group
- *(sample)* text with an RFC 9741 encoding holds an encoded sample
- generated code checks .bits in every backend but Dart (closes #107)
- RFC 9741 text encodings are validated; .det folds and .feature is its type (closes #109)
- cddlc sample prints an example value of a schema type (closes #110)
- full header and the schema's boilerplate in every generated file
- *(lua)* add a Lua backend (Lua 5.3+, no runtime dependencies)
- *(lua)* interop harness and build tests
- *(lua)* add a Lua 5.3+ backend (work in progress)
- *(java)* add a Java backend, for Java SE or Jakarta EE
- *(go)* add a Go backend

### Fixed

- *(java)* a uint above 2^63 is a CBOR integer, not a bignum
- *(nodejs, dart)* an optional nil member keeps a null that's there
- *(dart)* a member named by a keyword or a leading digit compiles
- *(python)* a schema named like a standard module doesn't hide it
- *(cpp)* a choice decodes a named alternative's text or integer literals
- *(csharp)* a map keyed by a choice or a byte string finds its entries
- *(schema-fuzz)* an app that doesn't run is a finding, not 0 values
- *(validate)* .regexp matches the whole text
- *(csharp)* a member named count, length, key or reader compiles
- .NET install hints that work on Debian, older Ubuntu and WSL
- schema-fuzz and refapp-matrix say what they need, instead of a traceback
- Python writes a float64 at 8 bytes, as C++ and C# do
- C++ holds a choice with named alternatives as a std::variant
- Python checks an inline choice member, both ways
- quoted member keys become identifiers in every backend
- C# and Python keep an optional nil member that's there
- every published schema that generates passes in C++ and C#
- C++ and C# defaults and test values that encode; tagged C# enums write their tag
- C# rejects a map missing a required member, and builds more published schemas
- C++ and C# build the published schemas they failed on
- C# JSON's other entries hold their type, and a named key among them is rejected
- C++ test values fill a boxed enum member; recursive.cddl gains both #224 shapes
- a named-type-or-null member holds null in C
- a C# enum's Default doesn't hold the enum again; named variants aren't JSON null
- a type-or-null choice is a pointer to the type in Go
- a type-or-null choice converts through the type in Node
- a type-or-null choice converts through the type in Lua
- a type-or-null choice is that type in Java
- a type-or-null choice converts through the type in Python
- test values end in empty arrays and tables, not null (Java, Lua, Python)
- a choice's tstr alternative holds its text in C JSON and Node
- Go test values end in empty slices, not nil, where the nesting stops
- an enum's Default in Rust is a variant that doesn't hold it again
- rename Dart rules named like a type the generated code uses
- tests of same-shape alternatives check the encoding
- Go, Node and Dart build tests pass with distro toolchains
- Rust and C# rules named like their own types don't clash
- WebDriver BiDi's Rust JSON round trips pass
- Dart's tstr alternative holds its text
- C rules named like system types don't clash
- a tagged type pinned to a literal round-trips
- a Rust member of an inline choice holds any alternative
- a map member that may repeat is optional or required
- Rust members of a plain primitive alias compile
- integer map keys are integers on the wire, not the members' names
- runtime type names can't collide with a schema's rules
- *(rust)* a member's constraints on a newtype alias check its inner value
- *(rust)* generic parameters in generated code can't clash with rule names
- *(rust)* enums and newtypes over ordered primitives derive Ord
- *(rust)* a recursive type holds a Box where it would contain itself
- a null alternative in a type choice is CBOR / JSON null, not the text "null"
- *(ir)* text-literal variant names are identifiers, unique per enum
- an inline array or map in a type choice is a type of its own
- *(codegen)* ranges always include their lower bound; C/C++ honour `...`
- *(sample)* floats at their width, and undefined, now that CBOR validation checks them
- *(validate)* CBOR keeps undefined, float widths and rejects duplicate keys (closes #91)
- *(nodejs)* test values for a .size range: the shortest allowed, and one shorter
- *(ir)* up to 256 alternatives, named by the literal that tells them apart (closes #120)
- socket, dotted and @ names become valid identifiers in every backend (closes #123)
- *(parser)* a comment above a map's first member documents it (closes #121)
- *(parser)* group entries need no comma, and syntax errors point where the parse stopped (closes #108)
- .within, .and, .bits, .plus and .cat are checked or computed (closes #86)
- an enumeration (&group) is the choice of the group's values (closes #85)
- a choice between groups is a choice between maps or arrays (closes #84)
- *(interop)* the TypeScript harness imports a hyphenated module's file
- choices between maps decode to the right variant in every backend (closes #102)
- *(ir)* a parenthesized member type is the type inside it
- groups are inlined where they are used (closes #83)
- *(csharp)* build and pass every reference schema against .NET 8
- maps with named members and other entries keep both (closes #82)
- tables ({ * tstr => uint }) lower to a MapDef across the parser, validator and backends
- prelude types lower to their RFC 8610 Appendix D definitions
- inline choices of primitives (int / float) work in every backend
- parse #mt.ai and map cuts; lower major types to their types
- *(csharp)* record arrays are encoded as arrays (untested: needs the .NET SDK)
- record arrays ([a: uint, b: tstr]) are encoded as arrays, not maps
- *(validate)* an untagged CBOR value no longer matches a tagged type
- *(dart)* generated CBOR code compiles and matches the other backends' bytes
- *(ir)* accept .size with a parenthesized count or range
- *(ir)* numeric bounds past i64::MAX no longer wrap

### Other

- release-plz knows the crates added since v1.2.0
- Merge pull request #309 from dgtlrift/feat-zod-json-schema
- Merge pull request #304 from dgtlrift/feat-php-backend
- Merge pull request #302 from dgtlrift/fix-optional-nil-node-dart
- Merge pull request #301 from dgtlrift/fix-python-stdlib-module
- Merge pull request #299 from dgtlrift/fix-csharp-choice-keys
- Merge pull request #293 from dgtlrift/fix-csharp-local-clash
- Merge pull request #290 from dgtlrift/feat-fuzz-shrink
- Merge pull request #285 from dgtlrift/feat-schema-fuzz
- Merge pull request #283 from dgtlrift/feat-refapp-batch
- Leave the Python bytecode as main has it (#283 removes it)
- Merge main; stop tracking Python bytecode
- Merge pull request #280 from dgtlrift/fix-cpp-inline-choice
- Merge pull request #278 from dgtlrift/fix-python-inline-choice
- Merge pull request #277 from dgtlrift/fix-python-quoted-keys
- reference applications and decode errors for C++, C# and Python
- Merge pull request #273 from dgtlrift/feat-csharp-decode-errors
- Merge pull request #264 from dgtlrift/fix-parenthesized-type-generic
- Merge branch 'feat-lua-any' into feat-dart-any
- Merge branch 'feat-node-any' into feat-lua-any
- Merge main into feat-node-any
- Merge pull request #240 from dgtlrift/feat-java-any
- Merge pull request #239 from dgtlrift/feat-python-any
- Merge pull request #244 from dgtlrift/fix-rust-enum-default-box
- Merge pull request #246 from dgtlrift/fix-go-nil-slice-test-values
- Merge pull request #247 from dgtlrift/fix-tstr-alternative
- Merge remote-tracking branch 'origin/main' into feat-c-any-raw
- Merge style-one-item-per-line (with main) into style-cargo-fmt
- Merge main into style-one-item-per-line
- check formatting with `cargo fmt --all --check`
- format the workspace with rustfmt
- Merge remote-tracking branch 'origin/main' into feat-rust-any-raw
- one item per line in lists that many changes add to
- Merge pull request #229 from dgtlrift/fix-dart-reserved-names
- Merge remote-tracking branch 'origin/main' into fix-go-recursive-types
- recommend chezmoi to sync ssh keys to build hosts
- document CDDLC_TEST_HOSTS and passwordless ssh for test-all.sh
- Merge pull request #211 from dgtlrift/fix-local-toolchain-builds
- Merge remote-tracking branch 'origin/main' into fix-rust-json-bidi-choices
- Merge pull request #190 from dgtlrift/fix-dart-tstr-alternative
- Merge remote-tracking branch 'origin/main' into fix-c-reserved-type-names
- Merge pull request #188 from dgtlrift/fix-tagged-bstr-literal-default
- Merge pull request #187 from dgtlrift/fix-rust-inline-choice-members
- Merge pull request #186 from dgtlrift/fix-repeated-map-member
- Merge pull request #161 from dgtlrift/fix-rust-newtype-checks
- Merge pull request #160 from dgtlrift/fix-rust-generic-names
- build tests: a release PR fails when a package registry stays unavailable
- build tests: check toolchains, say how to install them, and ride out registry outages
- Merge pull request #155 from dgtlrift/fix-null-variant
- Merge pull request #159 from dgtlrift/fix-rust-enum-keys
- *(ir)* restore the closing brace of #138's test
- Merge pull request #151 from dgtlrift/fix-literal-variant-names
- Merge main (with the test-file fix) into fix-literal-variant-names; #141's test in a file of its own
- *(ir)* restore a closing brace lost in a merge
- Merge remote-tracking branch 'origin/main' into fix-inline-choice-types
- Merge remote-tracking branch 'origin/main' into fix-literal-variant-names
- Merge remote-tracking branch 'origin/main' into test-published-corpus
- Merge remote-tracking branch 'origin/main' into fix-inline-choice-types
- published-schema corpus (RFCs, WebDriver BiDi), and the fixes it found
- Merge remote-tracking branch 'origin/main' into feat-text-controls
- Merge remote-tracking branch 'origin/main' into fix-validate-cbor-details
- Merge remote-tracking branch 'origin/main' into feat-text-controls
- Merge pull request #128 from dgtlrift/fix-nodejs-size-range
- Merge pull request #127 from dgtlrift/feat-sample
- Merge pull request #122 from dgtlrift/fix-first-member-doc
- Merge remote-tracking branch 'origin/main' into fix-first-member-doc
- Merge pull request #126 from dgtlrift/fix-group-choice-limit
- *(readme)* 256 alternatives, named by their literal ([#120](https://github.com/dgtlrift/cddlc/pull/120))
- *(parser)* restore the brace the merge dropped
- Merge remote-tracking branch 'origin/main' into fix-first-member-doc
- *(readme)* sockets and dotted, $ and @ names are supported ([#123](https://github.com/dgtlrift/cddlc/pull/123))
- Merge remote-tracking branch 'origin/main' into fix-socket-names
- Merge pull request #124 from dgtlrift/docs-readme-gaps
- Merge pull request #119 from dgtlrift/fix-optional-commas
- *(readme)* stale gaps, the broken constructs table, and the generate subcommand (closes #116)
- Merge remote-tracking branch 'origin/main' into fix-struct-choices
- *(interop)* running the harnesses with scripts/interop.sh
- run every language's interop vectors; fix Rust bstr aliases
- run every language's build tests
- Merge pull request #94 from dgtlrift/record-arrays-csharp
- build and test the generated C# with the .NET SDK
- Merge remote-tracking branch 'origin/main' into record-arrays-csharp
- Merge remote-tracking branch 'origin/main' into fix-prelude-types-2
- Merge remote-tracking branch 'origin/main' into record-arrays-csharp
- Merge branch 'fix-inline-choices' into fix-prelude-types-2
- Merge pull request #97 from dgtlrift/fix-inline-choices
- Merge remote-tracking branch 'origin/main' into fix-inline-choices
- Merge remote-tracking branch 'origin/main' into fix-parser-major-cut
- Merge pull request #93 from dgtlrift/fix-record-arrays
- Merge pull request #74 from dgtlrift/fix-ir-numeric-bounds
- Merge remote-tracking branch 'origin/main' into backend-lua
- Merge origin/main into fix-ir-numeric-bounds

## [1.2.0](https://github.com/dgtlrift/cddlc/compare/v1.1.0...v1.2.0) - 2026-11-24

### Changed

A minor release, not a patch: generated code changes its API or its dependencies, so code that calls it may need updating:

- C++ enums are a `Kind kind` plus a `std::variant` payload; constructors of text, `nil` and integer-literal variants take no argument (`Status::make_Warn()`) (#49).
- C++ with `--alloc heap` makes arrays `std::vector<T> items`, with no capacity limit (#50).
- Python packages need cbor2 >= 6.0 and Python 3.11; struct fields are keyword-only (#48).
- Rust `--no-std`: `tstr` is `heapless::String<N>` and `bstr` `heapless::Vec<u8, N>` (`N` from `--max-str`), arrays are always `heapless::Vec` with their own `encode_<name>` / `decode_<name>` functions, and heapless is a plain dependency (#65).
- Rust JSON: integer-literal enum variants hold a marker type (`Priority::Variant2(PriorityVariant2)`) instead of a `u64` (#63).
- Dependencies of generated projects: TypeScript moves to cborg 7, jest 30, TypeScript 6 and an explicit `@types/node`, and its `tsconfig` lists `"types": ["node", "jest"]`; Rust to minicbor 2.3 (was `>=2`), heapless 0.9 and base64 0.23; C JSON pins cJSON to a commit instead of `master`; C++ JSON pins nlohmann/json v3.12.0 (#51, #62).

### Fixed

- *(rust)* make --no-std output build as no_std
- *(nodejs)* leave absent optional members out of CBOR maps
- *(rust)* Rust JSON bstr aliases compile; integer-literal enums keep their variant
- *(python)* rework the Python backend so every reference schema passes
- *(cpp)* convert C++ JSON members by kind and compare in tests
- *(cpp)* honor --alloc heap with std::vector arrays
- *(cpp)* rework enums so every variant type encodes and decodes
- *(nodejs)* keep CBOR floats apart from integers in mixed enums
- *(rust)* write and check the tag on tagged members
- *(cpp)* pin nlohmann/json for C++ JSON output
- *(interop)* make the Rust, C and TypeScript harnesses compile and run
- *(nodejs)* decode a CBOR enum's float variant
- *(interop)* build real values for named members; make the C++ harness compile
- *(c, cpp)* optional C++ members decode correctly; literal members get their literal in tests
- text enums use their CDDL literal on the wire in every backend
- *(cpp)* make every alias its own struct
- *(nodejs)* decode CBOR tags; encode arrays element by element
- *(nodejs)* int-literal enums, float32 and nested test values
- *(nodejs)* make the generated tests actually run
- *(c, cpp)* build on macOS with current nanocbor; pin nanocbor
- *(rust)* a present null in an optional JSON member is no longer dropped
- .size on an integer bounds its value, not a length
- members typed true, false or nil no longer generate bytes
- *(rust)* give enum variant roundtrip tests unique names

### Other

- Build tests: new C JSON, C++ JSON, Rust JSON, Rust `--no-std` and Python JSON tests; the Python test runs pytest with the interpreter in `CDDLC_PYTHON` (or `python3`) and reports a skip without cbor2 >= 6 and pytest.
- CI: `actions/checkout` v7; the release-plz action v0.5.148 with release-plz 0.4.3 (#62).
- *(cpp)* rewrite the README from real generated output
- *(cli)* give each test a unique temp dir and remove it afterwards
- *(release)* release PRs only from scripts/release.sh; the workflow only releases

## [1.1.0] - 2026-11-02

The release candidates v1.1.0-rc.1 to rc.3, as a release, now from one repository.

### Added

- `cddlc validate` and the `cddlc-validate` crate: check JSON and CBOR documents against a schema.
- CDDL comments become doc comments in every backend (#8).
- Each generated type's and field's doc names its CDDL source line; `--no-source-comments` leaves it out (#9).
- Every generated source, header and test file opens with the cddlc release, commit, branch and remote that made it, and its inputs; `cddlc --version` reports them (#10).
- A static x86-64 Linux binary (musl) with each release, with its SHA-256.

### Fixed

- An inline array or map field type is generated as its own named type, not as bytes (#6).
- nodejs: JSON output fixes; decoders check primitive types; fields named like the decoder's locals (#2, #3, #5).
- rust: optional `bstr` defaults, CBOR heap fixes, native byte strings in binary formats; the optional-field deref; `(*v)` patterns (#1, #4).

### Other

- One repository: the 14 crates, until now submodules each in their own repo, are merged in under `crates/` with their whole history (git subtree, at the commits this repository pinned). They share the workspace version.
- Releases are made with release-plz (`release-plz.toml`, `scripts/release.sh`, `.github/workflows/release-plz.yml`); nothing is published to crates.io.
