# googlesql-rs

[![Crates.io](https://img.shields.io/crates/v/googlesql.svg)](https://crates.io/crates/googlesql)
[![Documentation](https://docs.rs/googlesql/badge.svg)](https://docs.rs/googlesql)
[![build](https://github.com/hirosassa/googlesql-rs/actions/workflows/test.yaml/badge.svg?branch=main)](https://github.com/hirosassa/googlesql-rs/actions/workflows/test.yaml)
[![codecov](https://codecov.io/gh/hirosassa/googlesql-rs/branch/main/graph/badge.svg)](https://codecov.io/gh/hirosassa/googlesql-rs)

Rust bindings for GoogleSQL (ZetaSQL).

Drives the prebuilt GoogleSQL engine published by
[goccy/googlesql-wasm](https://github.com/goccy/googlesql-wasm), giving you
GoogleSQL's parser, formatter, and analyzer without requiring a massive C++ /
Bazel toolchain. By default it links a prebuilt native library (`native-ffi`)
with no wasm runtime; enable the `wasmtime` feature to run the same module on
[wasmtime](https://wasmtime.dev/) instead.

## Features

- **No C++ build required** — just link (or run) the pre-compiled artifact of GoogleSQL
- **Light default build** — the default `native-ffi` backend links a prebuilt C-ABI library instead of pulling the wasmtime/cranelift dependency tree; opt into `wasmtime` when you want the runtime engine
- **Prebuilt artifacts fetched at build time** — the `native-ffi` cdylib (default) or `googlesql.wasm` (under `wasmtime`) is downloaded from GitHub Releases with SHA256 verification
- `unsafe` is denied crate-wide, allowed only at a few audited spots (each with a documented reason) — the `native-ffi` FFI shim is the main one
- **Alternate engines** — the `wasmtime` runtime engine or a fully source-compiled backend (`native`) ([details](#execution-backends))
- **Rich catalogs** — register tables, overloaded / templated / aggregate / analytic functions, table-valued functions, constants, procedures, types and property graphs, then analyze against them ([details](#analyzer-catalog))
- **Configurable analyzer** — language version and feature flags, reservable keywords, name-resolution mode, product mode, error-message rendering ([details](#configuring-the-module))
- **Panic-free on hostile input** — duplicate or builtin-colliding catalog names are rejected up front with `Error::Protocol`, and deeply nested SQL returns an ordinary `Error` instead of aborting (see [limitations](#limitations))

## Usage

```rust
use googlesql::Module;

fn main() -> Result<(), googlesql::Error> {
    let mut module = Module::new()?;
    let parsed = module.parse_statement("select a,b from t where a>1")?;
    println!("{}", parsed.canonical_sql());
    // SELECT
    //   a,
    //   b
    // FROM
    //   t
    // WHERE
    //   a > 1
    Ok(())
}
```

Syntax errors are returned as `Error::GoogleSql`.

### Traversing the AST

The parse result is returned as a self-contained AST tree; you can inspect the
type name, byte range within the source, and children of each node. Node text
is extracted from the byte range of the original SQL.

```rust
use googlesql::{AstNode, Module};

fn dump(node: &AstNode, sql: &str, depth: usize) {
    println!("{}{} {:?}", "  ".repeat(depth), node.kind(), node.text(sql));
    for child in node.children() {
        dump(child, sql, depth + 1);
    }
}

let mut module = Module::new()?;
let sql = "SELECT a, 42 FROM t";
let parsed = module.parse_statement(sql)?;
dump(parsed.root(), sql, 0);
// ASTQueryStatement None
//   ASTQuery None
//     ASTSelect None
//       ASTSelectList Some("a, 42")
//         ...
//           ASTIdentifier Some("a")
//         ASTSelectColumn Some("42")
//           ASTIntLiteral Some("42")
//       ASTFromClause Some("FROM t")
```

Upper-level container nodes may carry no position information (`byte_range()` returns `None`).

### Formatting

`format_sql` pretty-prints a statement into GoogleSQL's canonical layout.

```rust
use googlesql::Module;

let mut module = Module::new()?;
let formatted = module.format_sql("select a,b from t where a>1")?;
println!("{formatted}");
// SELECT
//   a,
//   b
// FROM
//   t
// WHERE
//   a > 1;
```

Like the parser, invalid SQL is returned as `Error::GoogleSql`.

### Analyzing

`analyze_statement` runs the GoogleSQL analyzer (type inference and name
resolution) over a statement. GoogleSQL's builtin functions and operators are
registered, so expressions resolve; the catalog otherwise has no user-defined
tables. It reports success or failure only.

```rust
use googlesql::Module;

let mut module = Module::new()?;

// Literals and builtin operators resolve successfully.
module.analyze_statement("SELECT 1 + 2 AS x")?;

// With no user tables in the catalog, table references fail name resolution.
assert!(module.analyze_statement("SELECT x FROM missing_table").is_err());
```

Syntax errors and unresolved names are returned as `Error::GoogleSql`.

To resolve real queries, register your tables as a catalog of `TableDef`s. The
richer analyzer APIs below all take `&[TableDef]`.

#### Output schema

`analyze_output_columns` returns the columns a query produces, each with its
(aliased) name, resolved type, and unique resolved-column id.

```rust
use googlesql::{ColumnDef, ColumnType, Module, TableDef};

let mut module = Module::new()?;
let users = TableDef {
    name: "users".to_string(),
    columns: vec![
        ColumnDef { name: "id".to_string(), ty: ColumnType::Int64 },
        ColumnDef { name: "name".to_string(), ty: ColumnType::String },
    ],
};

let columns = module.analyze_output_columns("SELECT id, name AS full_name FROM users", &[users])?;
for col in &columns {
    println!("{} : {} (id {})", col.name(), col.type_name(), col.id());
}
// id : INT64 (id 1)
// full_name : STRING (id 2)
```

#### Table and column lineage

`referenced_tables` reports the tables a query reads, each with the columns it
actually references (pruned to what the query needs).

```rust
let tables = module.referenced_tables(
    "SELECT u.name FROM users u JOIN orders o ON o.user_id = u.id",
    &[users, orders],
)?;
for table in &tables {
    println!("{} reads: {}", table.name(), table.columns().join(", "));
}
```

#### Resolved AST

`resolved_tree` returns the analyzer's fully typed output as a self-contained
tree of `ResolvedNode`s. Each node exposes its kind, resolved type, children,
and kind-specific details (column references, literal values, function and table
names, join/set-operation kinds, and more).

```rust
use googlesql::ResolvedNode;

fn print_tree(node: &ResolvedNode, depth: usize) {
    println!("{}{}", "  ".repeat(depth), node.kind());
    for child in node.children() {
        print_tree(child, depth + 1);
    }
}

if let Some(root) = module.resolved_tree("SELECT id FROM users WHERE id > 0", &[users])? {
    print_tree(&root, 0);
}
// ResolvedQueryStmt
//   ResolvedOutputColumn
//   ResolvedProjectScan
//     ResolvedFilterScan
//       ResolvedTableScan
//       ResolvedFunctionCall
//         ...
```

#### Analyzer catalog

The `*_in` methods (`analyze_statement_in`, `analyze_output_columns_in`,
`referenced_tables_in`, `resolved_tree_in`, ...) take a `Catalog`, which holds
more than tables: functions, table-valued functions, constants, procedures,
connections, named / enum / proto types, query parameters, property graphs and
nested sub-catalogs. Build it with struct-update syntax:

```rust
use googlesql::{
    ArgumentType, Catalog, ColumnDef, ColumnType, FunctionDef, FunctionKind, Module,
    SignatureDef, TableDef, TvfArgument, TvfDef,
};

let mut module = Module::new()?;
let catalog = Catalog {
    tables: vec![TableDef {
        name: "users".to_string(),
        columns: vec![
            ColumnDef { name: "id".to_string(), ty: ColumnType::Int64 },
            ColumnDef { name: "name".to_string(), ty: ColumnType::String },
        ],
    }],
    functions: vec![
        // One signature: `arguments -> return type`.
        FunctionDef::scalar("my_add", [ColumnType::Int64, ColumnType::Int64], ColumnType::Int64),
        // Overloads: the analyzer picks the signature matching the call, so the
        // return type follows the arguments.
        FunctionDef::new("my_abs")
            .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64))
            .with_signature(SignatureDef::new([ColumnType::Float64], ColumnType::Float64)),
        // Templates (`ANY TYPE`, `ARRAY<T>`): indexes `1..=5` bind per call.
        FunctionDef::scalar("first_of", [ArgumentType::ArrayAny(1)], ArgumentType::Any(1)),
        FunctionDef::aggregate("my_sum", [ColumnType::Int64], ColumnType::Int64),
        // Called as `my_rank() OVER (...)`; see `FunctionOptions` for the modifiers a
        // function accepts (`with_supports_over_clause`, `with_supports_limit`, ...).
        FunctionDef::new("my_rank")
            .with_kind(FunctionKind::Analytic)
            .with_signature(SignatureDef::new(Vec::<ColumnType>::new(), ColumnType::Int64)),
    ],
    table_functions: vec![
        TvfDef::new(
            "recent_users",
            [ColumnDef { name: "id".to_string(), ty: ColumnType::Int64 }],
        )
        .with_arguments([TvfArgument::Scalar(ColumnType::Int64)]),
    ],
    ..Catalog::default()
};

let columns = module.analyze_output_columns_in(
    "SELECT my_add(id, 1) AS a, my_abs(1.5) AS b, first_of([id]) AS c FROM users",
    &catalog,
)?;
// a : INT64, b : DOUBLE, c : INT64
module.analyze_output_columns_in("SELECT * FROM recent_users(5)", &catalog)?;
```

Optional and repeated arguments are set with `SignatureDef::with_cardinalities`
(`ArgumentCardinality`). Per-signature details live on `SignatureDef::with_options`
(`FunctionSignatureOptions`: hidden / internal signatures, signatures gated on a
language feature). `FunctionDef` and `SignatureDef` are `#[non_exhaustive]`, so
build them with `new` / `scalar` / `aggregate` and the `with_*` methods. `TvfDef`
takes the same optional / repeated / named / default arguments through
`TvfDef::with_cardinalities` and `TvfDef::with_argument_options`, and is
`#[non_exhaustive]` too (`TvfDef::new(name, columns).with_arguments(...)`).

A function name must not be a GoogleSQL builtin (`abs`, `count`, `if`, ...) and
names must be unique within a namespace of one catalog, compared
case-insensitively. A violation returns `Error::Protocol` naming the entry before
anything reaches the engine, and the `Module` stays usable. See the docs of
`Catalog` and `FunctionDef` for the exact rules.

### Configuring the module

`Module` carries analyzer / parser settings that apply to every later call:

```rust
use googlesql::{ErrorMessageMode, LanguageVersion, Module, NameResolutionMode, ProductMode};

let mut module = Module::new()?;
module.set_language_version(LanguageVersion::V1_2);          // features of a released version
module.set_product_mode(ProductMode::External);               // BigQuery-style type names
module.set_name_resolution_mode(NameResolutionMode::Strict);  // reject unqualified aliases
module.set_error_message_mode(ErrorMessageMode::MultiLineWithCaret);
module.enable_reservable_keyword("GRAPH_TABLE", true);        // reserve a keyword
```

Also available: `disable_language_features` / `enable_only_language_features`
(applied after the language version), `set_supported_statement_kinds`, and
`enable_all_reservable_keywords`. While reservable keywords are configured, each
parse allocates a handle that is only freed when the `Module` is dropped, so avoid
heavy parsing on such a long-lived `Module` (use a separate one without reserved
keywords). With `ErrorMessageMode::MultiLineWithCaret`, an error's message is
followed by the source line and a caret:

```text
googlesql error: Table not found: nope [at 1:15]
SELECT x FROM nope
              ^
```

### Error handling

Every fallible call returns `Error`. A problem reported by GoogleSQL itself
surfaces as `Error::GoogleSql`, carrying a `SqlError` whose `location()` gives
the offending line and column when GoogleSQL supplied one. Parse, analyze and
format errors all carry a location (the script parsers `parse_script`,
`parse_statements` and `parse_script_statements` do not). `location().offset(sql)`
resolves it to a byte offset and `span(sql)` to the byte range of the offending
token; GoogleSQL reports only where an error starts, so that range is inferred from
the source text.

```rust
use googlesql::Error;

if let Err(Error::GoogleSql(err)) = module.analyze_output_columns("SELECT missing_col FROM users", &[users]) {
    println!("{}", err.message());        // Unrecognized name: missing_col [at 1:8]
    if let Some(loc) = err.location() {
        println!("line {}, column {}", loc.line(), loc.column()); // line 1, column 8
    }
    let sql = "SELECT missing_col FROM users";
    if let Some(span) = err.span(sql) {
        println!("{}", &sql[span]);       // missing_col
    }
}
```

## Examples

Runnable examples live in [`examples/`](examples). Each builds its own catalog
and prints real output.

**Small API tours**

```sh
cargo run --example demo
cargo run --example format
cargo run --example analyze
cargo run --example output_columns
cargo run --example referenced_tables
cargo run --example resolved_tree
cargo run --example error_location
```

**Command-line tools** — they read the files you pass, or stdin, so they double
as templates for building your own tooling:

```sh
# sqlfmt: format every statement; --check exits 1 if anything would change
echo 'select a,b from t where a>1' | cargo run --example sqlfmt
cargo run --example sqlfmt -- --check queries.sql

# lineage: columns read per table, and where each output column comes from
echo 'SELECT id, UPPER(name) AS shout FROM users' |
  cargo run --example lineage -- --table users=id:INT64,name:STRING

# lint: SELECT * and UPDATE/DELETE without WHERE (exits 1 on findings)
echo 'SELECT * FROM t' | cargo run --example lint
```

CI builds every example (`cargo build --examples`) and runs them, and
`tests/examples.rs` checks the CLI tools' output and exit codes.

## Status

**Parser**

- ✅ Parse a statement and normalize it (`parse_statement` → `canonical_sql`)
- ✅ Parse whole scripts (`parse_script`) and iterate their statements (`parse_script_statements`)
- ✅ Parse a bare expression (`parse_expression`) or a type declaration (`parse_type`)
- ✅ Typed access to AST nodes (kind, byte range, child traversal), plus semantic accessors: identifier name, binary/unary operator, expression-subquery modifier (`ARRAY`/`EXISTS`/scalar), and literal value

**Formatter**

- ✅ Pretty-print a statement into GoogleSQL's canonical layout (`format_sql`)

**Analyzer**

- ✅ Validate a statement via type inference and name resolution (`analyze_statement`), with builtin functions/operators registered
- ✅ Analyze DML, DDL, and script statements — not only queries
- ✅ Analyze a standalone expression and report its inferred type (`analyze_expression`), optionally against named in-scope columns
- ✅ Resolve a type name to its canonical `Type` (`AnalyzeType`)
- ✅ Options: restrict analysis to selected statement kinds, toggle language features or pick a released language version (`set_language_version`), reserve keywords (`enable_reservable_keyword`), set the name-resolution mode, declare typed / infer positional query parameters, select the product mode (internal ZetaSQL vs. external / BigQuery), and choose how errors render (`ErrorMessageMode`)

**Analyzer catalog** (`TableDef` and friends)

- ✅ User-defined tables, including `ARRAY` / `STRUCT` / `RANGE` / `MAP` columns and nested sub-catalog namespaces
- ✅ User-defined scalar, aggregate and analytic functions, with multiple overloads (`SignatureDef`), template argument / return types (`ArgumentType`), and per-function / per-signature options (`FunctionOptions`, `FunctionSignatureOptions`)
- ✅ Table-valued functions, procedures, and named constants
- ✅ Catalog name collisions (duplicates, builtin function names) rejected up front with `Error::Protocol`
- ✅ User-defined named types, enum types, and proto message types
- ✅ External connections and property graphs (with edge tables)

**Analyzer outputs**

- ✅ Resolved query output schema (`analyze_output_columns` → `OutputColumn`)
- ✅ Table and column lineage (`referenced_tables` → `TableRef`)
- ✅ Fully typed resolved AST (`resolved_tree` → `ResolvedNode`): kind, resolved type, column references, literal values (scalar and composite `ARRAY` / `STRUCT` / `RANGE` / `JSON`), function/table names, cast types, parameters, aggregates, join/set-operation kinds, CTE names, DML/DDL structure, and more

**Errors**

- ✅ Structured error locations (`SqlError::location` → `ErrorLocation`: line, column, byte offset and token span of a GoogleSQL error, for parse, analyze and format errors)

### Limitations

Some GoogleSQL features cannot be reached through the wasm ABI that
goccy/googlesql-wasm exposes, so they are not part of the API:

- `SetDefaultTimeZone` — the ABI has no way to construct a time zone handle
  ([#207](https://github.com/hirosassa/googlesql-rs/issues/207)).
- `FunctionOptions` / `FunctionSignatureOptions` settings that the ABI accepts but
  that change nothing analysis can observe, or that cannot be reached:
  `is_deprecated` (function and signature; it only behaves like `is_hidden`, and
  deprecation warnings cannot be read because `DeprecationWarnings()` returns no
  data), `allow_external_usage`, `may_suppress_side_effects`,
  `module_name_from_import`, `uses_upper_case_sql_name`, the function-level
  `required_language_features` (not enforced; the signature-level one is exposed),
  `volatility`, `default_null_handling`, `supports_having_filter_modifier`,
  `supports_clamped_between_modifier`, a signature's `is_aliased_signature`,
  collation flags and `rewrite_options`. (`window_ordering_support` *is* exposed
  as `FunctionOptions::window_ordering_support`; it cannot be combined with turning
  off the distinct / where / group-by modifiers or with `hide_supported_signatures`.)
- Lambda arguments, function `Volatility` and host callbacks (for example a
  user-supplied `ConstantEvaluator`) — there is no corresponding ABI entry. Values
  and expressions are never *evaluated*; the analyzer only type-checks them.
- Optional and repeated arguments, argument names (named-argument calls) and
  default values of catalog functions *are* supported, through
  `SignatureDef::with_cardinalities` and `SignatureDef::with_argument_options`.
  Arguments may be a template or any type but `RANGE` / `MAP` / `PROTO`
  (`ARRAY` and `STRUCT` included). A default is a `DefaultValue` of the argument's
  type: `INT64`, `BOOL`, `DOUBLE`, `STRING`, `BYTES`, `DATE`, `TIMESTAMP`, `NUMERIC`,
  `BIGNUMERIC`, `ARRAY` or `STRUCT` constants; it is not an expression, and
  `DATETIME` / `TIME` / `INTERVAL` / `JSON` / `RANGE` / `MAP` / `PROTO` / `ENUM`
  defaults are not exposed. A default on a template argument fixes the type it
  takes when omitted, so it is derived from the value. A `BIGNUMERIC` default
  resolves, but `LiteralValue` has no `BIGNUMERIC` variant to read it back.
- TVF relation arguments have three separate limits:
  - **Repeated** relation arguments (`AnyRelation` or `Relation(schema)`) are
    permanently unsupported. Upstream googlesql `CHECK`-fails in the
    `FixedOutputSchemaTVF` constructor (`IsValidForTableValuedFunction`), a trap that
    poisons the module, so the crate rejects them with `Error::Protocol`.
  - **Optional** `TvfArgument::Relation(schema)` is waiting on a googlesql-wasm update.
    The bundled wasm pins an old upstream googlesql whose
    `FunctionArgumentTypeOptions::Deserialize` overwrites the cardinality when a
    relation schema is present (fixed upstream since); the crate rejects it with
    `Error::Protocol` until the wasm is rebuilt from a newer pin
    ([#247](https://github.com/hirosassa/googlesql-rs/issues/247)). The only setter that
    could add the schema afterwards (`FunctionArgumentTypeOptions::SetRelationInputSchema`)
    aborts the guest in the wasmify bridge, so there is no crate-side workaround.
  - A **required, named** `Relation(schema)` works (the schema is still enforced).

  A default on any relation argument is rejected with `Error::Protocol` too.
  `AnyRelation` can be optional and named, and scalar TVF arguments support optional,
  repeated, names and defaults.
- Procedure arguments take a `SignatureDef` (`ProcedureDef::with_signature`): types,
  optional / repeated cardinality and templates are enforced, and the return type is
  ignored. `CALL` resolves arguments positionally: the engine ignores argument names
  (including `name => value` syntax and unknown names), named-only kinds and default
  values, and does not fill omitted optional arguments into the resolved tree. The crate
  rejects a procedure signature that sets them, or any non-default
  `FunctionSignatureOptions`, with `Error::Protocol`. Use a
  `FunctionDef` if you need named or default arguments
  ([#240](https://github.com/hirosassa/googlesql-rs/issues/240)).
- `QUALIFY` is a non-reserved keyword, and GoogleSQL accepts a trailing comma in the
  select list (`SELECT 1, FROM t`). So an unquoted, unqualified column named `QUALIFY`
  right after a comma is read as a `QUALIFY` clause, not as a select item:
  `SELECT 1,QUALIFY W` parses as `SELECT 1 QUALIFY W`, and `SELECT 1, QUALIFY W FROM t`
  is a syntax error. This is the parser's own reading, so `Module::format_sql` does
  not change the statement's meaning
  ([#251](https://github.com/hirosassa/googlesql-rs/issues/251)). Backtick-quote the
  name (`` `QUALIFY` W ``) or qualify it (`t.QUALIFY W`) to get a column.
- `EnableMaximumLanguageFeaturesForDevelopment` is internal to upstream and is
  intentionally not exposed. Without any setting the maximum feature set is enabled.

Deeply nested SQL is bounded by the guest call-depth limit (see
[Execution backends](#execution-backends)): on `native` / `native-ffi` it returns
`Error::Wasm` once the limit trips, after which that `Module` is poisoned and must be
re-created.

## Fuzzing and property tests

Two layers check the parser, formatter and analyzer against the real engine (no mocks):

- **Property tests** run under a plain `cargo test` (`tests/property.rs`). Every SQL
  string the other tests use, plus a small `proptest` grammar of expressions, `SELECT`,
  `JOIN` and subqueries, must satisfy: whatever `format_sql` accepts re-parses, and
  `format(format(x)) == format(x)`. `proptest` draws a fresh random seed each run, so a latent formatter bug can surface
  as an intermittent failure (re-run with the printed minimal input). They run on
  whichever engine is enabled, so CI covers
  both `wasmtime` and `native-ffi`.
- **Fuzz targets** live in [`fuzz/`](fuzz) (a separate crate, nightly +
  [`cargo-fuzz`](https://rust-fuzz.github.io/book/cargo-fuzz.html)):

  | target | checks |
  | --- | --- |
  | `parse_format` | `parse_statement` and `format_sql` never panic, abort or hang |
  | `format_idempotent` | accepted input formats to re-parsable, idempotent text |
  | `analyze` | `analyze_statement_with_catalog` on a fixed two-table catalog never panics |

```sh
cargo install cargo-fuzz
cd fuzz
# wasmtime engine; drop the flags for the default native-ffi cdylib
cargo +nightly fuzz run parse_format --no-default-features --features wasmtime -- -max_total_time=60
```

A `GoogleSql` error is the normal answer for bad input; any other `Error` (a trap or a
protocol mismatch) counts as a crash. A crashing input is saved under
`fuzz/artifacts/<target>/`; reduce it with `cargo fuzz tmin` and add it to `tests/` as a
regression test.

**What this does and does not guarantee.** CI runs a ~60 s smoke per target on pull
requests and a longer run nightly (`.github/workflows/fuzz.yaml`, not a required check).
That is evidence against crashes and formatter round-trip regressions in the explored
input space, not a proof: the parser itself runs as uninstrumented wasm/native code, so
libFuzzer's coverage feedback sees only the Rust host side and mutation is close to
random around the seed corpus; inputs are capped at 1 KiB (deeper nesting hits the
documented call-depth limit); only the formatter's
idempotence/re-parsability is checked (not that the output means the same thing as the
input), and analysis is exercised against one small catalog.

## Building

The first build downloads the prebuilt artifact for the selected backend: the
`native-ffi` cdylib by default (~20 MB compressed), or `googlesql.wasm` (~14 MB)
under the `wasmtime` feature. Both are cached and SHA256-verified. For offline
environments or a locally available file, override the source via an environment
variable:

```sh
# wasmtime backend: use a local wasm file (skips the download)
GOOGLESQL_WASM=/path/to/googlesql.wasm cargo build --no-default-features --features wasmtime

# native-ffi backend (default): use a locally built cdylib (skips the download)
GUEST_FFI_LIB=/path/to/cdylib/dir cargo build
```

See [Execution backends](#execution-backends) below for choosing an engine.

### Execution backends

`Module::new` constructs the default engine; the specific engine is chosen at compile time
from the enabled features. Every other method is identical across engines, so the choice is
invisible past construction. `wasmtime` takes precedence when enabled, so a build with both
features keeps `Module::new` on wasmtime while `Module::new_native_ffi` reaches the cdylib
engine (this is how the differential tests compare them).

- **`native-ffi`** (the default) links a prebuilt C-ABI shared library (a `cdylib`) with no
  wasm runtime, and also unlocks `Module::new_native_ffi`. `build.rs` downloads the optimized
  library for your target from a GitHub Release (zstd-compressed, SHA256-verified) and links it
  in seconds. Prebuilt for `aarch64-apple-darwin` (Apple Silicon), `x86_64-unknown-linux-gnu` and
  `aarch64-unknown-linux-gnu`; **on any other target** (x86_64 macOS, Windows, …) build the
  `cdylib` from source and point `GUEST_FFI_LIB` at it, or disable the default and use
  `wasmtime` instead (the only option on Windows for now: the transpiled guest does not yet
  compile for MSVC targets).
  Because a `cdylib` keeps its bundled `std` internal, it links cleanly under any rustc version.
  The guest is generated with a call-depth limit, so deeply nested SQL returns an ordinary
  `Error` instead of overflowing the host stack (releases of the prebuilt library before the
  limit, up to `native-ffi-v0.1.2`, abort instead: use `wasmtime` or a large-stack thread for
  untrusted input there) — see
  [`docs/NATIVE.md`](docs/NATIVE.md#deeply-nested-sql-the-guest-call-depth-limit).
- **`wasmtime`** runs the module on [wasmtime](https://wasmtime.dev/), fetching `googlesql.wasm`
  at build time. It is the portable engine — works on every target and needs no prebuilt
  library — at the cost of pulling the wasmtime/cranelift dependency tree.
- **`native`** adds `Module::new_native`, the same engine as `native-ffi` but compiled from the
  transpiled `guest` crate into your build rather than linked as a cdylib. The transpiled code is
  large and not committed, so provision it first — see [`docs/NATIVE.md`](docs/NATIVE.md).

```sh
# Default: prebuilt native engine, no multi-minute compile, no wasmtime tree
# (downloads the cdylib for your target):
cargo build --release

# Portable wasmtime engine instead (e.g. on a target with no prebuilt cdylib):
cargo build --release --no-default-features --features wasmtime
```

For details on the internal architecture and the WASM host ABI, see [`docs/SPIKE.md`](docs/SPIKE.md).

## License

Apache-2.0 (following GoogleSQL / ZetaSQL).
