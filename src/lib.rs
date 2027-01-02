//! Rust bindings for `GoogleSQL` (`ZetaSQL`).
//!
//! Drives the prebuilt `GoogleSQL` engine published by goccy/googlesql-wasm (by
//! default a prebuilt native library, or the WebAssembly module on wasmtime), so
//! you get `GoogleSQL`'s parser, formatter, and analyzer without building the C++
//! library or writing any `unsafe` FFI.
//!
//! # Quick start
//!
//! Everything hangs off a single [`Module`], which owns the engine instance.
//! Create one and reuse it across queries:
//!
//! ```rust,no_run
//! use googlesql::Module;
//!
//! let mut module = Module::new()?;
//!
//! // Parse a statement, then re-print it in canonical form.
//! let stmt = module.parse_statement("SELECT 1 AS n")?;
//! println!("parsed: {}", stmt.canonical_sql());
//!
//! // Pretty-print (format) a query.
//! println!("formatted: {}", module.format_sql("select 1")?);
//! # Ok::<(), googlesql::Error>(())
//! ```
//!
//! # What you can do
//!
//! - **Parse** SQL into an untyped syntax tree — [`Module::parse_statement`]
//!   returns a [`ParsedStatement`] whose [`root`](ParsedStatement::root) is an
//!   [`AstNode`] you can walk. [`Module::parse_expression`] does the same for a
//!   bare expression fragment (e.g. `a + 1`), [`Module::parse_type`] for a
//!   type declaration (e.g. `ARRAY<INT64>`), and [`Module::parse_script`] for a
//!   full script with scripting constructs (`DECLARE`, `IF`, `WHILE`, `BEGIN
//!   ... END`).
//! - **Format** SQL — [`Module::format_sql`] canonicalizes and pretty-prints a
//!   statement.
//! - **Analyze** SQL against a catalog of [`TableDef`]s — check that a statement
//!   resolves ([`Module::analyze_statement`]), read its output schema
//!   ([`Module::analyze_output_columns`] → [`OutputColumn`]), find the tables and
//!   columns it reads ([`Module::referenced_tables`] → [`TableRef`]), or walk its
//!   fully typed resolved AST ([`Module::resolved_tree`] → [`ResolvedNode`]).
//!   Beyond tables, a [`Catalog`] can carry user-defined functions
//!   ([`FunctionDef`], with overloads and templated arguments), table-valued
//!   functions, constants, procedures and types; pass it to the `*_in` methods
//!   (e.g. [`Module::analyze_output_columns_in`]).
//! - **Configure** the analyzer and parser — language version and features,
//!   reservable keywords, name-resolution and product modes, and error message
//!   rendering (see [`Module::set_language_version`] and its neighbours).
//!
//! # Errors
//!
//! Every fallible call returns [`Error`]. A problem reported by `GoogleSQL` itself
//! (a syntax error, an unresolved name, an unsupported feature) surfaces as
//! [`Error::GoogleSql`], carrying a [`SqlError`] whose
//! [`location`](SqlError::location) exposes the offending [`ErrorLocation`] when
//! `GoogleSQL` supplied one.
//!
//! # Backends
//!
//! [`Module::new`] constructs the default engine. Which engine that is depends on
//! the enabled features: with the default `native-ffi` feature it links a
//! prebuilt C-ABI cdylib (no wasm runtime); with the `wasmtime` feature it runs
//! the module on wasmtime, which takes priority when both are enabled. The
//! optional `native` feature additionally exposes `Module::new_native` (the same
//! engine as `native-ffi`, but compiled from transpiled Rust rather than linked
//! as a cdylib). Every method past construction is backend-agnostic, so only
//! construction differs. See `docs/NATIVE.md` for the native backends, including
//! provisioning the large transpiled `guest` crate for `--features native`.
#![warn(missing_docs)]

mod analyzer;
mod ast;
mod backend;
mod builtin_function_names;
mod decimal;
mod error;
mod formatter;
#[cfg(feature = "native")]
mod native_backend;
#[cfg(feature = "native-ffi")]
mod native_ffi_backend;
mod parser;
mod pb;
mod resolved;
mod runtime;
#[cfg(feature = "wasmtime")]
mod wasmtime_backend;

// At least one execution backend must be selected, otherwise `Module::new` has
// no engine to construct. The default feature set enables `native-ffi`; a build
// with `--no-default-features` must opt back into one of the backends.
#[cfg(not(any(feature = "wasmtime", feature = "native-ffi", feature = "native")))]
compile_error!(
    "no execution backend enabled: turn on one of the `native-ffi` (default), \
     `wasmtime`, or `native` features"
);

pub use analyzer::{
    ArgumentCardinality, ArgumentOptions, ArgumentType, Catalog, ColumnDef, ColumnType,
    ConstantDef, ConstantValue, DefaultValue, EnumDef, EnumValue, ErrorMessageMode, FunctionDef,
    FunctionKind, FunctionOptions, FunctionSignatureOptions, GraphEdgeTableDef, GraphLabelDef,
    GraphNodeReferenceDef, GraphNodeTableDef, GraphPropertyDef, LanguageFeature, LanguageVersion,
    NameResolutionMode, NamedArgumentKind, NamedCatalog, NamedType, ProcedureDef, ProductMode,
    PropertyGraphDef, QueryParameter, SignatureDef, StatementKind, StructField, TableDef,
    TvfArgument, TvfDef, WindowOrderSupport,
};
pub use ast::{AstNode, BinaryOp, BinaryOperator, Literal, SubqueryModifier, UnaryOp};
pub use error::{Error, ErrorLocation, SqlError, SqlErrorKind};
pub use parser::{ParsedExpression, ParsedScript, ParsedStatement, ParsedStatements, ParsedType};
pub use resolved::{
    CastInfo, ColumnReference, CreateMode, ErrorMode, InsertMode, JoinType, LimitOffset,
    LiteralValue, MergeAction, MergeMatch, OutputColumn, ResolvedNode, SetOperation, SubqueryKind,
    TableRef,
};
pub use runtime::Module;
