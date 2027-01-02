# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `ResolvedNode::column_list`, `ResolvedNode::column` and `ResolvedNode::output_name`
  report the columns, with their ids, that scans, computed columns and output columns
  produce, so a column reference can be traced back to its definition.
- `ResolvedNode::error_mode` and the `ErrorMode` enum report whether a scalar,
  aggregate or analytic function call was written with the `SAFE.` prefix.

### Changed

- `ResolvedNode::function_name`, `argument_count` and `distinct` now also report
  analytic function calls, where they returned `None` before.

## [0.6.0] - 2026-12-27

### Added

- `TvfArgument::Relation(schema)` can now be named when it is required (#261). The schema
  is still enforced through the name, e.g. `f(r => (SELECT 1 AS a))`.
- `TvfArgument::Relation(schema)` can now be optional, with or without a name (#247),
  e.g. `f()` and `f(TABLE t)` both resolve and a supplied input is still checked against
  the schema. This needed googlesql.wasm v0.5.0, which no longer drops the cardinality
  of a relation argument that carries a schema. Repeated relation arguments stay
  rejected with `Error::Protocol` (upstream `CHECK`).
- The prefix `**` operator is now accepted by the parser and formatter (new in
  googlesql.wasm v0.5.0; it was a syntax error in v0.4.0, e.g. `SELECT ** a`). Formatting
  nested `**` is not idempotent, see Known limitations (#265).

### Changed

- googlesql.wasm is updated from v0.4.0 to v0.5.0 (GoogleSQL 2026.12.1) (#264). The
  host ABI service and method ids are remapped for the new module, and the native guest
  is regenerated from it.

- **BREAKING:** with googlesql.wasm v0.5.0, `||` is parsed as an `ASTConcatExpr` node
  instead of an `ASTBinaryExpression` (#264). For such a node `AstNode::binary_operator()`
  returns `None`, and `BinaryOp::Concat` is no longer produced (the variant remains, so
  matches stay exhaustive). Code that detected concatenation through the operator must
  check the node kind instead; it is n-ary, so the operands of `a || b || c` are the three `children()` of one node. Migrate:

  ```rust
  // before
  let is_concat = node.binary_operator().is_some_and(|op| op.operator() == BinaryOp::Concat);
  // after
  let is_concat = node.kind() == "ASTConcatExpr";
  ```

- A property graph that declares the same property name in several labels or element
  tables now shares one declaration per name, because the v0.5.0 guest aborts on a second
  declaration. A name declared with different types in one graph is rejected with
  `Error::Protocol` (#264).

- Clean builds are faster: the `wasmtime` dependency is trimmed to the features this crate
  uses (the public `wasmtime` feature is unchanged) and the package uses resolver 1 so each
  crate in the wasmtime tree is built once (#263).

- The `Error::Protocol` message for a rejected repeated TVF relation argument now states
  the cause: it is unsupported upstream (permanent), see the README Limitations (#247).

- **BREAKING:** `ProcedureDef` is now `#[non_exhaustive]` and holds a
  `signature: SignatureDef` instead of `arguments: Vec<ColumnType>`, so it can no longer
  be built with a struct literal (#240). Same approach as `FunctionDef` (#212) and
  `TvfDef` (#242). Migrate:

  ```rust
  // before
  ProcedureDef { name: "my_proc".into(), arguments: vec![ColumnType::Int64] }

  // after (the return type is ignored for a procedure)
  ProcedureDef::new("my_proc")
      .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64))
  ```

- **BREAKING:** `TvfDef` is now `#[non_exhaustive]`, so it can no longer be built with a
  struct literal (#242). Same approach as `FunctionDef` (#212): it lets TVF argument
  options land without breaking callers again. Migrate:

  ```rust
  // before
  TvfDef {
      name: "recent_users".into(),
      arguments: vec![TvfArgument::Scalar(ColumnType::Int64)],
      columns: vec![ColumnDef { name: "id".into(), ty: ColumnType::Int64 }],
  }

  // after
  TvfDef::new("recent_users", [ColumnDef { name: "id".into(), ty: ColumnType::Int64 }])
      .with_arguments([TvfArgument::Scalar(ColumnType::Int64)])
  ```

### Known limitations

- `format_sql` is not idempotent for nested prefix `**` operators (e.g. `SELECT ** ** a`
  formats to `** (** (a))`, then to `** ** (a)`). `**` is new in googlesql.wasm v0.5.0
  (a syntax error in v0.4.0) and the formatter output is upstream's; the output still
  re-parses. The `format_idempotent` fuzz target skips the idempotence assertion for
  inputs containing `**` (#265).

### Tests

- The formatter property test now generates right-nested `JOIN ... ON ... ON` (also with
  `USING`, three levels deep and parenthesized), and the fuzz seed corpus covers it. Possible
  now that #244 is fixed.
- The `QUALIFY` skip in the `format_idempotent` fuzz target and the `QUALIFY` exclusion in
  the property test's identifier pool are removed; the corpus covers a column named
  `QUALIFY` (#251). Format idempotence and re-parse equality hold for these inputs.

### Documentation

- Corrected the earlier #251 note: `format_sql` does **not** silently change the meaning
  of `SELECT 1,QUALIFY W`. The parser already reads `QUALIFY W` as a clause, and
  `format_sql` prints that faithfully. No behavior change.
- README Limitations now documents that a column named `QUALIFY` right after a comma is
  read by the parser as a `QUALIFY` clause (trailing comma in the select list plus a
  non-reserved keyword), with the workaround (backtick-quote or qualify the name); a test
  pins the parse and format output on both backends (#251).
- `Module::set_supported_statement_kinds` now documents that `SELECT` is always
  admitted once any statement-kind restriction is set, and a test pins it.

### Fixed

- `Module::resolved_tree` failed with `Protocol("string field not found")` on an empty
  string constant (`SELECT ''`, or a `DefaultValue::String("")` argument default),
  because proto3 omits an empty string field; it now reads as `""` (#256).
- A `Module` lost its default maximum language feature set after the first parse:
  later `parse_statement` / `parse_script` / `parse_statements` /
  `parse_script_statements` (and analyses after a parse) rejected gated syntax
  such as pipe syntax or right-nested `JOIN ... ON ... ON`. Wiring the cached
  `LanguageOptions` into the parser consumes its contents, so the configuration is
  now re-applied to the same handle before its next use (no new handle per parse,
  and keyword overrides no longer grow memory per parse). Fixes #244.
- A default on a template argument (`Any(n)`, `ArrayAny(n)`, `Arbitrary`, ...) used
  to fail the engine's `default_value_type != nullptr` check. The type is now
  derived from the default and sent as `default_value_type` for templates only; a
  fixed-type argument must leave it unset, which it still does (#241).
- Parsing an empty string or bytes literal (`''`, `b''`) no longer fails with a
  `Protocol` error: the guest omits an empty proto3 field, which is now read as an empty
  value. Found by the new formatter property tests.
- `Module::parse_statement`, `parse_expression` and `parse_type` errors now carry a
  `SqlError::location()`. The parser's position travels in a payload the wasm
  boundary drops, so it is recovered on the failure path only by re-analyzing the
  input and adopting the position when the messages agree. The script parsers
  (`parse_script`, `parse_statements`, `parse_script_statements`) still report no
  location.
- `ArgumentOptions` with a non-default `named_kind` but no `name` is now rejected with
  an error instead of being silently built as an ordinary argument.

### Added

- `ProcedureDef::with_signature` accepts a `SignatureDef` (#240): `CALL` arguments may now
  be optional or repeated (`SignatureDef::with_cardinalities`) and templated
  (`ArgumentType`), through the same signature builder as functions. The signature's
  return type is ignored. `CALL` resolves arguments positionally and ignores names,
  named-only kinds and defaults, so a signature with `argument_options` or non-default
  `options` is rejected with `Error::Protocol` rather than silently dropped (see the
  README's Limitations).
- `FunctionOptions::window_ordering_support` / `with_window_ordering_support` and
  `WindowOrderSupport` (`Unsupported` / `Optional` / `Required`) (#243): lets a
  catalog analytic function (or an aggregate with `OVER`) accept or require
  `OVER (ORDER BY ...)`, which made rank/lag-style functions unusable before. The
  ABI's `FunctionOptions` handle for it has no constructor, so such a function is
  built from a serialized `FunctionProto` instead. That message cannot turn off
  `supports_distinct_modifier` / `supports_where_modifier` /
  `supports_group_by_modifier` or turn on `hide_supported_signatures`, so those
  combinations (and a function without `OVER`) return `Error::Protocol`. Non-breaking:
  `FunctionOptions` is `#[non_exhaustive]` and the default keeps today's behavior.
- Optional and repeated `SignatureDef` arguments may now be `ARRAY` or `STRUCT`
  (nested too), and `DefaultValue` gains `Date`, `Timestamp`, `Numeric`,
  `BigNumeric`, `Array` and `Struct` (#241). `NUMERIC` / `BIGNUMERIC` defaults are
  decimal strings encoded to the engine's scaled two's-complement bytes. Still
  rejected: `RANGE` / `MAP` / `PROTO` arguments (`Error::Protocol`). Non-breaking:
  `DefaultValue` is `#[non_exhaustive]`.
- `TvfDef::with_cardinalities` and `TvfDef::with_argument_options` (#242): optional and
  repeated TVF arguments, argument names (`name => value` calls), `NamedOnly` and
  default values, reusing `ArgumentCardinality` and `ArgumentOptions`. Scalar arguments
  support all of them; `TvfArgument::AnyRelation` supports optional and a name. A
  relation argument cannot go through `Function::Deserialize` (it traps the guest), so
  its cardinality and name are carried by a scalar placeholder whose options are
  transplanted onto a relation-kind argument. A repeated relation argument, an optional
  or named `TvfArgument::Relation(schema)` and a default on any relation argument abort
  the guest in the engine, so they are rejected with `Error::Protocol` before any engine
  call (see the README's Limitations).
- `sqlfmt`, `lineage` and `lint` command-line examples (`examples/`), smoke-run in CI (#238).
- Formatter property tests (`tests/property.rs`): idempotence and re-parsability over the
  existing test SQL and a `proptest` grammar, on both the `wasmtime` and `native-ffi`
  engines; plus `cargo-fuzz` targets in `fuzz/` (`parse_format`, `format_idempotent`,
  `analyze`) with a PR smoke run and a nightly run in CI.
- `ErrorLocation::token_span` and `SqlError::span`: the byte range of the source
  token an error points at (identifier, quoted literal or single character; empty
  at end of input). `GoogleSQL` reports only where an error starts, so the end is
  inferred from the source text. Additive: `Error`, `SqlError` and `ErrorLocation`
  are unchanged, so this is not a breaking change.
- `aarch64-unknown-linux-gnu` joins the `native-ffi` prebuilt-cdylib targets (built on
  `ubuntu-24.04-arm` and exercised by the `native-ffi` CI job); it is shipped from
  `native-ffi-v0.1.5` (#236, #277).
  Windows (`x86_64-pc-windows-msvc`) was evaluated and is not shipped: the wasm2rs-generated
  guest uses `std::os::unix` APIs and does not compile with MSVC. x86_64 macOS is not
  planned (Intel Mac is end of life); use `GUEST_FFI_LIB`.
- `SignatureDef::with_cardinalities` and `ArgumentCardinality`: mark a signature's
  arguments as required, optional (at most once) or repeated (zero or more times).
  Probing #216 showed the ABI's `NewFunctionArgumentType*` constructors take only a
  concrete occurrence *count* and `FunctionArgumentTypeOptions` has no cardinality
  setter, so the cardinality is delivered through `Function::Deserialize` of a
  one-argument `FunctionProto`. Optional and repeated arguments are limited to
  template and scalar types.
- `SignatureDef::with_argument_options`, `ArgumentOptions`, `NamedArgumentKind` and
  `DefaultValue`: give a signature's arguments names (so a call can pass
  `f(x => 1)`, with the `NamedArguments` language feature) and default values for
  optional arguments (an omitted argument resolves to the default literal).
  Probing #230 showed they ride the same carrier `FunctionProto`
  (`argument_name`, `named_argument_kind`, `default_value`); setting
  `default_value_type` makes the analyzer fail an internal check, so it is left
  unset. Defaults are scalar (`INT64`, `BOOL`, `DOUBLE`, `STRING`, `BYTES`).

## [0.5.0] - 2026-12-13

### Changed

- **BREAKING:** `FunctionDef` is now `#[non_exhaustive]` and holds
  `signatures: Vec<SignatureDef>` instead of `arguments` / `return_type`, so it can
  no longer be built with a struct literal and those two fields are gone (#212).
  This is the one breaking change meant to let later additions (template
  arguments, analytic mode, function options, signature options) land without
  breaking callers again. Migrate:

  ```rust
  // before (0.4.x)
  FunctionDef {
      name: "my_add".into(),
      arguments: vec![ColumnType::Int64, ColumnType::Int64],
      return_type: ColumnType::Int64,
      kind: FunctionKind::Scalar,
  }

  // after: one signature
  FunctionDef::scalar("my_add", [ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
  // `FunctionDef::aggregate(...)` for `FunctionKind::Aggregate`

  // after: overloads
  FunctionDef::new("my_abs")
      .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64))
      .with_signature(SignatureDef::new([ColumnType::Float64], ColumnType::Float64))
  ```

  Code that read `f.arguments` / `f.return_type` now reads
  `f.signatures[i].arguments` / `.return_type`.
- **BREAKING (for `SignatureDef` as introduced by #212):** `SignatureDef::arguments`
  is now `Vec<ArgumentType>` and `return_type` is `ArgumentType`, to carry template
  types (#218). `SignatureDef` is new in this release, so nothing that compiled
  against 0.4.x is affected; only code written against a pre-release build needs
  `ColumnType::X.into()` / `ArgumentType::Fixed(ColumnType::X)` where it built or
  read those fields directly. `SignatureDef::new`, `FunctionDef::scalar` and
  `aggregate` still take plain `ColumnType`s (converted via `From`).
- The `wasmtime` feature now depends on wasmtime / wasmtime-wasi 51 (from 50) (#202).

### Added

- `FunctionDef` overloads (#212): a catalog function carries several signatures
  (`FunctionDef::new` + `with_signature`, with `SignatureDef::new`), and the analyzer
  picks the one matching the call's argument types, so the return type follows the
  arguments. `FunctionDef::scalar` / `aggregate` remain shortcuts for a single
  signature. A function with no signatures fails analysis with `Error::Protocol`.
- `ArgumentType` (`Fixed`, `Any(n)`, `ArrayAny(n)`, `ProtoAny`, `StructAny`,
  `EnumAny`, `Arbitrary`, `RangeAny`; `#[non_exhaustive]`) (#218): `SignatureDef` and
  `FunctionDef::scalar`/`aggregate` accept templated argument and return types
  such as `ANY TYPE` and `ARRAY<T>` alongside concrete `ColumnType`s (which convert
  via `From`, so existing calls compile unchanged). Template indexes `1..=5` bind
  per call; a conflicting binding is an analysis error, a template return type
  that no argument shares is an analysis error, and an index outside `1..=5` is
  `Error::Protocol`.
- `FunctionKind::Analytic` and `FunctionOptions` for catalog functions (#222).
  An analytic function is called as `f(x) OVER (...)` and fails without `OVER`;
  it implies `supports_over_clause`. `FunctionDef::with_options` attaches a
  `FunctionOptions` (`#[non_exhaustive]`, `Default`, `with_*` builders) holding the
  flags whose effect shows up in analysis: `supports_over_clause`,
  `supports_window_framing`, `supports_distinct_modifier`,
  `supports_null_handling_modifier`, `supports_limit`, `supports_order_by`,
  `supports_having_modifier`, `supports_where_modifier`,
  `supports_group_by_modifier`, `supports_safe_error_mode`,
  `hide_supported_signatures` and `sql_name`. Defaults match `GoogleSQL`'s, so
  existing `FunctionDef` code is unchanged. A scalar function with
  `supports_over_clause` is rejected up front with `Error::Protocol` (it would
  abort the guest).
- `FunctionSignatureOptions` for catalog function signatures, attached with
  `SignatureDef::with_options` (#223; `#[non_exhaustive]`, `Default`, `with_*`
  builders). `is_hidden` leaves the signature out of a "No matching signature"
  error's signature list (a call it matches still resolves; with no visible
  signature the error becomes "Function not found"), `is_internal` makes the
  analyzer never select the signature, and `required_language_features` (via
  `with_required_language_feature`, all must be enabled) skips the signature and
  tries the other overloads unless every feature is on under the `Module`'s
  language version / `enable_only_language_features` /
  `disable_language_features`. `is_deprecated` is not exposed: it behaves exactly
  like `is_hidden`. Default options send the same request as before.
- `Module::set_language_version()` and the `#[non_exhaustive]` `LanguageVersion`
  enum (`Current`, `V1_0` ... `V1_4`) (#211): restricts the language to the
  features of a released version (exactly that set on, everything else off). The
  version is applied before the feature settings, so `disable_language_features()`
  subtracts from it and `enable_only_language_features()` replaces it. Unset by
  default, which keeps the maximum feature set.
- `Module::set_name_resolution_mode()` and the `#[non_exhaustive]`
  `NameResolutionMode` enum (`Default`, `Strict`) (#208): `Strict` rejects an alias
  used without a qualifier, e.g. `SELECT b FROM t, UNNEST(a)`.
- `Module::enable_reservable_keyword()` and
  `Module::enable_all_reservable_keywords()` (#208): reserve (or unreserve)
  keywords such as `GRAPH_TABLE` for both parsing and analysis. A keyword
  `GoogleSQL` does not allow to be reserved is reported as an error on the next
  parse or analysis. While keywords are reserved, each parse allocates a handle
  that is only freed when the `Module` is dropped; avoid heavy parsing on such a
  long-lived `Module`.
- `Module::set_error_message_mode()` and the `#[non_exhaustive]` `ErrorMessageMode`
  enum (`WithPayload`, `OneLine`, `MultiLineWithCaret`) (#206): selects how
  analysis errors render their message. The default matches `OneLine`
  (`... [at line:col]`); `MultiLineWithCaret` appends the source line and a caret.
- `AstNode::subquery_modifier()` and the `#[non_exhaustive]` `SubqueryModifier`
  enum (`Scalar`, `Array`, `Exists`, `Value`) (#205): distinguishes
  `ARRAY(SELECT ...)`, `EXISTS(SELECT ...)` and a plain scalar `(SELECT ...)` on
  `ASTExpressionSubquery` nodes (`None` for every other kind). An unknown wire
  value is `Error::Protocol`.

### Fixed

- A catalog function named like a `GoogleSQL` builtin (`first`, `abs`, `count`,
  `if`, ... and internal `$`-prefixed names, case-insensitive) or registered twice
  in one catalog no longer traps the guest and poisons the `Module` (#220).
  Analysis now fails up front with `Error::Protocol` naming the function, and the
  `Module` stays usable. The builtin check covers the top-level catalog only (a
  `NamedCatalog` has no builtins).
- Duplicate catalog entries no longer trap the guest and poison the `Module`
  (#221). Registering a name twice (case-insensitively) in one namespace of one
  catalog or sub-catalog, namely tables, constants, table functions, procedures,
  connections, named types, enums, property graphs or sub-catalogs, now fails up
  front with `Error::Protocol` naming the entry. Two namespaces are shared (a table
  and a property graph cannot have the same name, nor can a named type and an
  enum), and a graph label cannot repeat anywhere in one property graph. Names may
  still repeat across other namespaces and across sub-catalogs, and unlike
  functions none of these collide with builtin names. See `Catalog`.
- `SqlError::location()` now also recognises the `[at line:column]` suffix when
  it ends the first line of a multi-line message (`MultiLineWithCaret` mode)
  (#206).

### Known limitations

- `SetDefaultTimeZone`, lambda arguments, function `Volatility` and host
  callbacks cannot be exposed: the wasm ABI has no entry for them (#207).
  Optional / default arguments of catalog functions are not supported yet (#216).
  `EnableMaximumLanguageFeaturesForDevelopment` is upstream-internal and
  deliberately not exposed (#210).

## [0.4.2] - 2026-11-27

### Added

- `bundled-tzdb` feature: bundles the IANA tz database (the `tzdb` crate) into
  the wasmtime backend instead of reading the host's `/usr/share/zoneinfo`, so
  analysis is reproducible across hosts. Opt-in on unix (pulls `libc` for the
  per-user cache root); the `wasmtime` feature now also activates `tzdb`. (#170)
- The `native-ffi` backend verifies the guest-ffi ABI version at instantiation:
  `NativeFfiInstance::new` calls `guest_abi_version()` and returns
  `Error::Instantiate` on a mismatch with the expected version (1). The
  temporary `guest_ffi_from_source` test gate was removed, so the depth-limit
  and allocation-failure tests always run. (#197)

### Changed

- The native guest is now generated with wasm2rs v0.7.0 (from v0.2.0) and a
  guest call-depth limit of 1800 (`--call-depth-limit`, pinned as
  `CALL_DEPTH_LIMIT` in `scripts/native-guest.lock`). Deeply nested SQL now
  returns an ordinary `Error::Wasm` on the `native` and `native-ffi` engines
  instead of overflowing the host's native stack and aborting the process; the
  limit is sized so the deepest allowed recursion fits an 8 MiB thread stack
  (not a 2 MiB one), and costs about 2% analyze / 1% parse latency on
  `aarch64-apple-darwin` (the guard is placed only on call-graph nodes a
  recursion must pass through). The `native` engine now catches a typed guest
  trap and poisons the instance, as the `native-ffi` shim already did. See
  `docs/NATIVE.md`. (#194)
  - The prebuilt `native-ffi` cdylib is pinned to `native-ffi-v0.1.3`, built
    from the new guest, so default `native-ffi` consumers get the limit. (#196)
  - wasm2rs 0.6 no longer writes `data_N.bin` side files unless asked, so the
    guest tree consists of `lib.rs` and `funcs_N.rs`.
- Enabled the full `clippy::pedantic` group and tightened the rust-hardening
  lints (`unsafe_op_in_unsafe_fn`, `allow_attributes`); production lint
  suppressions were removed or narrowed. Docs gained `# Errors` sections and
  pure accessors are `#[must_use]`. No behavior change. (#182, #185)
- Dependency updates: `zstd` 0.14.3 to 0.14.4. (#174)

### Fixed

- Windows: every analyzer call on the wasmtime backend trapped with
  `unreachable` because the host has no tz database. The backend now bundles
  one on Windows. Linux/macOS behavior is unchanged (the host database is still
  used unless `bundled-tzdb` is enabled). (#170)
- Protobuf decoding: a 10th varint byte with bits beyond the 64-bit range is now
  rejected instead of silently truncated, and negative `int32` values are
  sign-extended instead of clamped to 0. (#177)
- Protobuf decoders now distinguish an absent field from a malformed one:
  truncated varints, truncated length-delimited/fixed fields and wrong wire
  types surface as `Error::Protocol` instead of being treated as absent (a
  truncated handle used to become the null pointer). Encoders are infallible. (#184)
- The wasmtime and `native-ffi` backends bounds-check or fallibly allocate the
  guest read buffer before use, so a guest-supplied length can no longer abort
  the process on allocation failure; out-of-range reads return `Error::Memory`.
  (#179, #180)
- `native-ffi`: after a guest trap the instance is poisoned and later calls fail
  fast instead of running on a half-executed guest; guest allocation failure is
  detected and reported as `Error::Memory`; all status codes share one mapping.
  The shim and library also assert `Send` and guard the teardown stderr write.
  (#183, #188)

### Documentation

- Documented the host stack-overflow limit of natively run guests and how to
  avoid it. (#189)

## [0.4.1] - 2026-11-02

### Changed

- Bundled `googlesql.wasm` updated from goccy/googlesql-wasm v0.3.4 to v0.4.0,
  and the native guest is now generated with wasm2rs v0.2.0.
  - v0.4.0 exports `LenientFormatSql` and `FormatterOptions`, which shifts the
    wasm ABI: every service id from 634 up moves by one, and the free-function
    method ids after `FormatSql` (the parser entry points and `Unparse`) move by
    one. The internal ids were updated to match; there is no public API change.
  - The prebuilt `native-ffi` cdylib is republished from the new inputs.
  - `LenientFormatSql` is not exposed yet: the v0.4.0 wasm returns an empty
    response for it (also reproducible with the upstream Go bindings).

## [0.4.0] - 2026-08-16

### Changed

- **The default execution backend is now `native-ffi`** (a prebuilt C-ABI
  cdylib) instead of wasmtime, and **the wasmtime engine is now optional**,
  gated behind a new `wasmtime` feature. A default `cargo add googlesql` no
  longer pulls the wasmtime/cranelift dependency tree; it links the prebuilt
  cdylib instead. `Module::new` now returns whichever engine the enabled
  features select — wasmtime when the `wasmtime` feature is on (it takes
  precedence), otherwise the `native-ffi` cdylib, otherwise the `native`
  (wasm2rs) engine.
  - **Breaking for two setups.** (1) Builds that relied on `Module::new` being
    wasmtime without enabling a feature must now add `--features wasmtime` (or
    `--no-default-features --features wasmtime`). (2) The default now requires a
    prebuilt cdylib: it ships for `aarch64-apple-darwin` and
    `x86_64-unknown-linux-gnu`; on any other target either build the cdylib from
    source and set `GUEST_FFI_LIB`, or switch to `--no-default-features
    --features wasmtime`.
  - docs.rs documents the `wasmtime` and `native-ffi` backends (via
    `package.metadata.docs.rs`), since its sandbox cannot fetch the default
    cdylib.

## [0.3.1] - 2026-08-11

### Fixed

- **`native-ffi`**: the prebuilt C-ABI `cdylib` is now relocatable. Its Mach-O
  install name is `@rpath/libguest_ffi.dylib` (and its ELF `SONAME` the bare
  `libguest_ffi.so`) instead of an absolute build-tree path, so a consumer can
  ship the library next to its binary and resolve it via an rpath. `build.rs`
  now publishes the resolved library directory to dependents as
  `DEP_GUEST_FFI_LIBDIR` for that purpose; see
  [`docs/NATIVE.md`](docs/NATIVE.md) for the consumer-side `build.rs` snippet.
- **`native-ffi`**: refresh the pinned prebuilt cdylibs to `native-ffi-v0.1.1`,
  the first Release built with the relocatable install name above.

## [0.3.0] - 2026-08-10

### Added

#### Native execution backends (optional)

- **`native`** — `Module::new_native` runs the module through the
  wasm2rs-transpiled guest compiled into your build, with no wasmtime runtime.
  The transpiled sources are large and provisioned separately; see
  [`docs/NATIVE.md`](docs/NATIVE.md).
- **`native-ffi`** — `Module::new_native_ffi` links a prebuilt C-ABI `cdylib`
  fetched from a GitHub Release (zstd-compressed, SHA256-verified) instead of
  compiling the guest, avoiding the multi-minute build. Prebuilt for
  `aarch64-apple-darwin` and `x86_64-unknown-linux-gnu`; any other target builds
  the `cdylib` from source via `GUEST_FFI_LIB`.

The public API is identical across engines — the backend choice is invisible
past construction.

### Changed

- Precompile the bundled `googlesql.wasm` to a `.cwasm` at build time and
  deserialize it at startup instead of JIT-compiling on first use.
- Abstract the wasm engine behind an internal `GuestInstance` trait, isolating
  the wasmtime implementation and making the alternate backends possible.
- Parameterize the benchmarks by backend.
- Bump dependencies: `wasmtime-wasi` 47.0.3, `sha2` 0.11, and `criterion` 0.8.2.

### Fixed

- Free the wasm response buffer even when reading the response fails, so a
  failed read no longer leaks guest memory.

## [0.2.0] - 2026-08-01

### Added

#### Parser

- Parse whole scripts, including scripting constructs, via `Module::parse_script`,
  and iterate their statements incrementally with `parse_script_statements`.
- Parse a bare SQL expression (`parse_expression`) or a standalone SQL type
  declaration (`parse_type`), not just full statements.
- Read semantic detail off syntax nodes: an `ASTIdentifier`'s unquoted name, the
  operator of an `ASTBinaryExpression` or `ASTUnaryExpression`, and the typed
  value of a literal node.

#### Analyzer — accepted statements and options

- Analyze DML, DDL, and script statements, not only queries.
- Analyze a standalone expression and report its inferred type
  (`analyze_expression`), optionally against named in-scope columns.
- Analyze every statement of a multi-statement script in one call.
- Resolve a type name to its canonical `Type` via `AnalyzeType`.
- Constrain analysis: restrict it to selected statement kinds, toggle individual
  language features off, or enable only a chosen set from a minimal baseline.
- Declare typed query parameters ahead of analysis, and infer the types of
  undeclared positional parameters.
- Select the product mode (internal ZetaSQL vs. external / BigQuery).

#### Analyzer — catalog registration

- Register `ARRAY`, `STRUCT`, `RANGE`, and `MAP` typed columns.
- Register user-defined scalar functions, aggregate functions, and named
  constants.
- Register table-valued functions: fixed-output-schema, with scalar arguments,
  and with relation arguments.
- Register user-defined procedures (for `CALL`), external connections, and
  nested sub-catalogs exposed as namespaces.
- Register user-defined named types, enum types, and proto message types.
- Register user-defined property graphs and their edge tables.

#### Resolved tree

- Expose DML/DDL structure through the resolved tree: `INSERT` conflict mode and
  target columns, `CREATE TABLE` column types and existence mode, `MERGE`
  `WHEN`-clause match and action types, and the `CreateMode` of `CREATE VIEW`,
  `CREATE TABLE AS SELECT`, and other `CREATE` forms.
- Read the value of resolved literal nodes: narrow and complex scalars, and
  composite `ARRAY`, `STRUCT`, `RANGE`, and `JSON` values.

### Changed

- Reuse a persistent wasm-side request region across RPCs, reducing per-call
  overhead on the hot parse path.

## [0.1.0] - 2026-07-30

### Added

- Parse SQL into a typed syntax tree (`Module::parse_statement` → `ParsedStatement` / `AstNode`).
- Canonicalize and pretty-print SQL (`Module::format_sql`).
- Analyze statements against a catalog of `TableDef`s:
  - validate a statement (`analyze_statement`, `analyze_statement_with_catalog`);
  - read a query's output schema (`analyze_output_columns` → `OutputColumn`);
  - report the tables and columns a query reads (`referenced_tables` → `TableRef`);
  - expose the fully typed resolved AST (`resolved_tree` → `ResolvedNode`).
- Structured error locations: `Error::GoogleSql` carries a `SqlError` whose
  `location()` returns an `ErrorLocation` (line and column).
- Coarse error classification: `SqlError::kind()` returns a `SqlErrorKind`
  (`Syntax`, `Unsupported`, or `Analysis`) derived from the message.

### Changed

- Internal wasm-ABI failures (a null handle, a missing response field, an
  unrecognized enum value) now surface as a new `Error::Protocol` variant
  instead of `Error::GoogleSql`, so a binding/module contract mismatch is no
  longer misclassified as a GoogleSQL query error.
- Enable integer overflow checks in release builds (`overflow-checks = true`),
  backing the compile-time ban on unchecked arithmetic with a runtime guard.
