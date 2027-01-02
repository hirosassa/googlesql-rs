//! Typed access to the analyzer's resolved output.
//!
//! The analyzer produces a resolved AST whose leaves carry inferred types. This
//! module walks that tree once to extract the query's output schema (each column
//! name and its resolved type) into a self-contained Rust value that holds no
//! wasm handles.
//!
//! The walk borrows nodes owned by the `AnalyzerOutput` (and types owned by the
//! `TypeFactory`); it must run while both are still alive and frees nothing it
//! visits. The service/method ids were measured from the wazero reference glue.

use std::ops::Range;

use crate::error::{Error, check_error};
use crate::pb;
use crate::runtime::Module;

const SVC_ANALYZER_OUTPUT: i32 = 615;
const MID_RESOLVED_EXPR: i32 = 7;
const MID_RESOLVED_STATEMENT: i32 = 9;
const MID_UNDECLARED_POSITIONAL_PARAMETERS: i32 = 11;

/// Node kinds (from `wasmify_get_type_name`) that the walks match on.
const KIND_QUERY_STMT: &str = "ResolvedQueryStmt";
const KIND_TABLE_SCAN: &str = "ResolvedTableScan";
const KIND_COLUMN_REF: &str = "ResolvedColumnRef";
const KIND_LITERAL: &str = "ResolvedLiteral";
const KIND_FUNCTION_CALL: &str = "ResolvedFunctionCall";
const KIND_AGGREGATE_FUNCTION_CALL: &str = "ResolvedAggregateFunctionCall";
const KIND_ANALYTIC_FUNCTION_CALL: &str = "ResolvedAnalyticFunctionCall";
const KIND_CAST: &str = "ResolvedCast";
const KIND_PARAMETER: &str = "ResolvedParameter";
const KIND_JOIN_SCAN: &str = "ResolvedJoinScan";
const KIND_ORDER_BY_ITEM: &str = "ResolvedOrderByItem";
const KIND_SET_OPERATION_SCAN: &str = "ResolvedSetOperationScan";
const KIND_AGGREGATE_SCAN: &str = "ResolvedAggregateScan";
const KIND_LIMIT_OFFSET_SCAN: &str = "ResolvedLimitOffsetScan";
const KIND_SUBQUERY_EXPR: &str = "ResolvedSubqueryExpr";
const KIND_WITH_ENTRY: &str = "ResolvedWithEntry";
const KIND_WITH_REF_SCAN: &str = "ResolvedWithRefScan";
const KIND_GET_STRUCT_FIELD: &str = "ResolvedGetStructField";
const KIND_ARRAY_SCAN: &str = "ResolvedArrayScan";
const KIND_PROJECT_SCAN: &str = "ResolvedProjectScan";
const KIND_COMPUTED_COLUMN: &str = "ResolvedComputedColumn";
const KIND_OUTPUT_COLUMN: &str = "ResolvedOutputColumn";
const KIND_COLUMN_DEFINITION: &str = "ResolvedColumnDefinition";
const KIND_INSERT_STMT: &str = "ResolvedInsertStmt";
const KIND_CREATE_TABLE_STMT: &str = "ResolvedCreateTableStmt";
const KIND_CREATE_TABLE_AS_SELECT_STMT: &str = "ResolvedCreateTableAsSelectStmt";
const KIND_CREATE_VIEW_STMT: &str = "ResolvedCreateViewStmt";
const KIND_CREATE_MATERIALIZED_VIEW_STMT: &str = "ResolvedCreateMaterializedViewStmt";
const KIND_CREATE_EXTERNAL_TABLE_STMT: &str = "ResolvedCreateExternalTableStmt";
const KIND_CREATE_FUNCTION_STMT: &str = "ResolvedCreateFunctionStmt";
const KIND_MERGE_WHEN: &str = "ResolvedMergeWhen";

/// Resolved type names (from `Type::TypeName`) of the scalar literals whose
/// values [`LiteralValue`] models.
const TYPE_INT64: &str = "INT64";
const TYPE_BOOL: &str = "BOOL";
const TYPE_STRING: &str = "STRING";
const TYPE_DOUBLE: &str = "DOUBLE";
const TYPE_BYTES: &str = "BYTES";
const TYPE_DATE: &str = "DATE";
const TYPE_TIMESTAMP: &str = "TIMESTAMP";
const TYPE_INT32: &str = "INT32";
const TYPE_UINT32: &str = "UINT32";
const TYPE_UINT64: &str = "UINT64";
const TYPE_FLOAT: &str = "FLOAT";
const TYPE_NUMERIC: &str = "NUMERIC";
const TYPE_DATETIME: &str = "DATETIME";
const TYPE_TIME: &str = "TIME";
const TYPE_INTERVAL: &str = "INTERVAL";

/// `ResolvedNode` base class: `GetChildNodes` enumerates any node's children and
/// `IsExpression` reports whether a node carries a resolved type.
const SVC_RESOLVED_NODE: i32 = 1293;
const MID_GET_CHILD_NODES: i32 = 9;
const MID_IS_EXPRESSION: i32 = 17;
/// `GetParseLocationRangeOrNULL` returns the node's `ParseLocationRange`, or a
/// null handle when the analyzer recorded no location for it.
const MID_PARSE_LOCATION_RANGE: i32 = 15;

/// `ParseLocationRange`: `Start`/`End` are the range's `ParseLocationPoint`s.
const SVC_PARSE_LOCATION_RANGE: i32 = 759;
const MID_RANGE_START: i32 = 13;
const MID_RANGE_END: i32 = 8;

/// `ResolvedExpr` base class: `Type` is the expression's resolved type.
const SVC_RESOLVED_EXPR: i32 = 1075;
const MID_EXPR_TYPE: i32 = 10;

/// `ResolvedColumnRef`: `Column` is the `ResolvedColumn` the reference reads;
/// `IsCorrelated` is whether it reads a column from an enclosing query.
const SVC_RESOLVED_COLUMN_REF: i32 = 925;
const MID_COLUMN_REF_COLUMN: i32 = 6;
const MID_COLUMN_REF_IS_CORRELATED: i32 = 8;

/// `ResolvedCast`: `Expr` is the operand being cast; its resolved type is the
/// cast's source type, while the cast node's own type is the target type.
const SVC_RESOLVED_CAST: i32 = 905;
const MID_CAST_EXPR: i32 = 8;
const MID_CAST_RETURN_NULL_ON_ERROR: i32 = 20;

/// `ResolvedParameter`: `Name` is the query parameter's name (e.g. `p` for `@p`).
const SVC_RESOLVED_PARAMETER: i32 = 1311;
const MID_PARAMETER_NAME: i32 = 7;

/// `ResolvedJoinScan`: `JoinType` is the join's kind, as a
/// `ResolvedJoinScanEnums::JoinType` (1=INNER, 2=LEFT, 3=RIGHT, 4=FULL);
/// `HasUsing` is whether the join was written with a `USING` clause.
const SVC_RESOLVED_JOIN_SCAN: i32 = 1243;
const MID_JOIN_TYPE: i32 = 15;
const MID_JOIN_SCAN_HAS_USING: i32 = 9;
const JOIN_TYPE_INNER: i32 = 1;
const JOIN_TYPE_LEFT: i32 = 2;
const JOIN_TYPE_RIGHT: i32 = 3;
const JOIN_TYPE_FULL: i32 = 4;

/// `ResolvedOrderByItem`: `IsDescending` is whether the item sorts `DESC`.
const SVC_RESOLVED_ORDER_BY_ITEM: i32 = 1303;
const MID_IS_DESCENDING: i32 = 14;

/// `ResolvedSetOperationScan`: `OpType` is the set operator, as a
/// `ResolvedSetOperationScanEnums::SetOperationType` (1=UNION ALL,
/// 2=UNION DISTINCT, 3=INTERSECT ALL, 4=INTERSECT DISTINCT, 5=EXCEPT ALL,
/// 6=EXCEPT DISTINCT).
const SVC_RESOLVED_SET_OPERATION_SCAN: i32 = 1387;
const MID_OP_TYPE: i32 = 19;
const OP_TYPE_UNION_ALL: i32 = 1;
const OP_TYPE_UNION_DISTINCT: i32 = 2;
const OP_TYPE_INTERSECT_ALL: i32 = 3;
const OP_TYPE_INTERSECT_DISTINCT: i32 = 4;
const OP_TYPE_EXCEPT_ALL: i32 = 5;
const OP_TYPE_EXCEPT_DISTINCT: i32 = 6;

/// `ResolvedAggregateScanBase`: `GroupByList` holds the `ResolvedComputedColumn`s
/// that define the query's grouping keys.
const SVC_RESOLVED_AGGREGATE_SCAN_BASE: i32 = 802;
const MID_GROUP_BY_LIST: i32 = 22;
const MID_AGGREGATE_LIST: i32 = 14;

/// `ResolvedComputedColumn`: `Column` is the `ResolvedColumn` it defines.
const SVC_RESOLVED_COMPUTED_COLUMN: i32 = 929;
const MID_COMPUTED_COLUMN_COLUMN: i32 = 8;

/// `ResolvedColumnDefinition`: `Name` is the declared column name (the `a` in
/// `CREATE TABLE t (a INT64)`), returned as a string; `Type` is the declared
/// column type, returned as a `Type` handle rendered via `Type::TypeName`.
const SVC_RESOLVED_COLUMN_DEFINITION: i32 = 920;
const MID_COLUMN_DEFINITION_NAME: i32 = 19;
const MID_COLUMN_DEFINITION_TYPE: i32 = 33;

/// `ResolvedInsertStmt`: `InsertMode` is the conflict-handling mode, as a
/// `ResolvedInsertStmtEnums::InsertMode` (1=OR ERROR, 2=OR IGNORE,
/// 3=OR REPLACE, 4=OR UPDATE); a plain `INSERT` is `OR ERROR`.
/// `InsertColumnList` is the list of target `ResolvedColumn`s the statement
/// writes into (the `(id)` in `INSERT INTO t (id) ...`).
const SVC_RESOLVED_INSERT_STMT: i32 = 1241;
const MID_INSERT_MODE: i32 = 36;
const MID_INSERT_COLUMN_LIST: i32 = 28;
const INSERT_MODE_OR_ERROR: i32 = 1;
const INSERT_MODE_OR_IGNORE: i32 = 2;
const INSERT_MODE_OR_REPLACE: i32 = 3;
const INSERT_MODE_OR_UPDATE: i32 = 4;

/// `ResolvedCreateStatement` (the base of `ResolvedCreateTableStmt` and the
/// other CREATE forms): `CreateMode` is the existence-handling mode, as a
/// `ResolvedCreateStatementEnums::CreateMode` (1=CREATE, 2=CREATE OR REPLACE,
/// 3=CREATE IF NOT EXISTS). The method is on the base service, so it is invoked
/// with the concrete statement's handle (an upcast).
const SVC_RESOLVED_CREATE_STATEMENT: i32 = 993;
const MID_CREATE_MODE: i32 = 6;
const CREATE_MODE_DEFAULT: i32 = 1;
const CREATE_MODE_OR_REPLACE: i32 = 2;
const CREATE_MODE_IF_NOT_EXISTS: i32 = 3;

/// `ResolvedMergeWhen` (one `WHEN` clause of a `MERGE`): `ActionType` is the
/// action it performs, as a `ResolvedMergeWhenEnums::ActionType` (1=INSERT,
/// 2=UPDATE, 3=DELETE); `MatchType` is which rows it applies to, as a
/// `ResolvedMergeWhenEnums::MatchType` (1=MATCHED, 2=NOT MATCHED BY SOURCE,
/// 3=NOT MATCHED BY TARGET).
const SVC_RESOLVED_MERGE_WHEN: i32 = 1285;
const MID_MERGE_ACTION_TYPE: i32 = 8;
const MID_MERGE_MATCH_TYPE: i32 = 20;
const MERGE_ACTION_INSERT: i32 = 1;
const MERGE_ACTION_UPDATE: i32 = 2;
const MERGE_ACTION_DELETE: i32 = 3;
const MERGE_MATCH_MATCHED: i32 = 1;
const MERGE_MATCH_NOT_MATCHED_BY_SOURCE: i32 = 2;
const MERGE_MATCH_NOT_MATCHED_BY_TARGET: i32 = 3;

/// `ResolvedLimitOffsetScan`: `Limit`/`Offset` are the row-count expressions
/// (each a literal or parameter, or a null handle when the clause is absent).
const SVC_RESOLVED_LIMIT_OFFSET_SCAN: i32 = 1245;
const MID_LIMIT: i32 = 10;
const MID_OFFSET: i32 = 14;

/// `ResolvedSubqueryExpr`: `SubqueryType` is the kind of subquery, as a
/// `ResolvedSubqueryExprEnums::SubqueryType` (1=SCALAR, 2=ARRAY, 3=EXISTS,
/// 4=IN). Later values (`LIKE ANY/ALL`) name syntax this wasm build rejects.
const SVC_RESOLVED_SUBQUERY_EXPR: i32 = 1413;
const MID_SUBQUERY_TYPE: i32 = 35;
const SUBQUERY_TYPE_SCALAR: i32 = 1;
const SUBQUERY_TYPE_ARRAY: i32 = 2;
const SUBQUERY_TYPE_EXISTS: i32 = 3;
const SUBQUERY_TYPE_IN: i32 = 4;

/// `ResolvedWithEntry`: `WithQueryName` is the CTE alias (the `t` in
/// `WITH t AS (...)`), returned as a string.
const SVC_RESOLVED_WITH_ENTRY: i32 = 1457;
const MID_WITH_QUERY_NAME: i32 = 13;

/// `ResolvedWithRefScan`: `WithQueryName` is the CTE name this scan reads (the
/// `t` in `... SELECT id FROM t`), returned as a string.
const SVC_RESOLVED_WITH_REF_SCAN: i32 = 1463;
const MID_WITH_REF_SCAN_QUERY_NAME: i32 = 8;

/// `ResolvedLiteral`: `Value` is the constant the literal carries;
/// `HasExplicitType` is whether its type was stated rather than inferred.
const SVC_RESOLVED_LITERAL: i32 = 1247;
const MID_LITERAL_VALUE: i32 = 17;
const MID_LITERAL_HAS_EXPLICIT_TYPE: i32 = 7;

/// `ResolvedGetStructField`: `FieldIdx` is the zero-based position of the struct
/// field this node reads.
const SVC_RESOLVED_GET_STRUCT_FIELD: i32 = 1125;
const MID_FIELD_IDX: i32 = 12;

/// `ResolvedArrayScan`: `ElementColumn` is the column each array element is
/// bound to (the `x` in `UNNEST(...) AS x`); `IsOuter` is whether the scan was
/// written as a `LEFT JOIN` (keeping input rows with empty arrays).
const SVC_RESOLVED_ARRAY_SCAN: i32 = 885;
const MID_ARRAY_SCAN_ELEMENT_COLUMN: i32 = 19;
const MID_ARRAY_SCAN_IS_OUTER: i32 = 26;

/// `Value` (`zetasql::Value)`: scalar accessors, each returning the contents in
/// response field 1 for the matching type.
const SVC_VALUE: i32 = 1570;
const MID_VALUE_BOOL: i32 = 118;
const MID_VALUE_DOUBLE: i32 = 123;
const MID_VALUE_INT64: i32 = 137;
const MID_VALUE_STRING: i32 = 155;
const MID_VALUE_BYTES: i32 = 119;
const MID_VALUE_DATE: i32 = 121;
const MID_VALUE_TIMESTAMP_MICROS: i32 = 113;
const MID_VALUE_IS_NULL: i32 = 140;
const MID_VALUE_INT32: i32 = 136;
const MID_VALUE_UINT32: i32 = 159;
const MID_VALUE_UINT64: i32 = 160;
const MID_VALUE_FLOAT: i32 = 132;
// The complex scalars expose their value through a child object handle whose
// own accessor prints the canonical text form.
const MID_VALUE_NUMERIC: i32 = 150;
const MID_VALUE_DATETIME: i32 = 122;
const MID_VALUE_TIME: i32 = 156;
const MID_VALUE_INTERVAL: i32 = 138;
const SVC_NUMERIC_VALUE: i32 = 756;
const MID_NUMERIC_APPEND_TO_STRING: i32 = 12;
const SVC_DATETIME_VALUE: i32 = 670;
const MID_DATETIME_DEBUG_STRING: i32 = 9;
const SVC_TIME_VALUE: i32 = 1556;
const MID_TIME_DEBUG_STRING: i32 = 9;
const SVC_INTERVAL_VALUE: i32 = 737;
const MID_INTERVAL_APPEND_TO_STRING: i32 = 3;
// Composite value accessors: a nested child's type is not known statically, so
// the reader routes on `TypeKind` and recurses into the element values.
const MID_VALUE_NUM_ELEMENTS: i32 = 147;
const MID_VALUE_ELEMENT: i32 = 124;
const MID_VALUE_NUM_FIELDS: i32 = 148;
const MID_VALUE_FIELD: i32 = 130;
const MID_VALUE_RANGE_START: i32 = 154;
const MID_VALUE_RANGE_END: i32 = 127;
const MID_VALUE_JSON_STRING: i32 = 144;
const MID_VALUE_TYPE: i32 = 157;
const MID_VALUE_TYPE_KIND: i32 = 158;
const SVC_STRUCT_TYPE: i32 = 1528;
const MID_STRUCT_TYPE_FIELD: i32 = 16;
// `TypeKind` enum values used to route composite values.
const TYPE_KIND_ARRAY: i32 = 17;
const TYPE_KIND_STRUCT: i32 = 18;
const TYPE_KIND_JSON: i32 = 27;
const TYPE_KIND_RANGE: i32 = 30;

/// `ResolvedFunctionCallBase`: `Function` is the catalog function the call
/// invokes, and `Function::Name` is its name (e.g. `$add`, `lower`).
const SVC_RESOLVED_FUNCTION_CALL_BASE: i32 = 1102;
const MID_FUNCTION: i32 = 22;
const MID_ARGUMENT_LIST_SIZE: i32 = 14;
const MID_ERROR_MODE: i32 = 20;
// `ResolvedFunctionCallBaseEnums::ErrorMode`.
const ERROR_MODE_DEFAULT: i32 = 1;
const ERROR_MODE_SAFE: i32 = 2;
const SVC_FUNCTION: i32 = 700;
const MID_FUNCTION_NAME: i32 = 31;

/// `ResolvedNonScalarFunctionCallBase`: `Distinct` is whether the aggregate or
/// analytic call applies DISTINCT (e.g. `COUNT(DISTINCT x)`). Scalar
/// `ResolvedFunctionCall`s do not inherit this base.
const SVC_RESOLVED_NON_SCALAR_FUNCTION_CALL_BASE: i32 = 1295;
const MID_DISTINCT: i32 = 8;

/// `ResolvedScan` base class: `ColumnList` is the scan's referenced columns.
const SVC_RESOLVED_SCAN: i32 = 1375;
const MID_SCAN_COLUMN_LIST: i32 = 13;

/// `ResolvedTableScan`: `Table` is the catalog table the scan reads, and
/// `Table::Name` is its catalog name (the physical table, not any query alias).
/// `ColumnIndexList` maps each scanned column to its ordinal in the base table.
const SVC_RESOLVED_TABLE_SCAN: i32 = 1421;
const MID_TABLE_SCAN_TABLE: i32 = 40;
const MID_TABLE_SCAN_ALIAS: i32 = 10;
const MID_TABLE_SCAN_COLUMN_INDEX_LIST: i32 = 12;
const SVC_TABLE: i32 = 1547;
const MID_TABLE_NAME: i32 = 9;

/// `ResolvedQueryStmt`: `OutputColumnList` is the query's output columns;
/// `IsValueTable` is whether the query produces a value table (one unnamed
/// value per row rather than a named-column row).
const SVC_RESOLVED_QUERY_STMT: i32 = 1335;
const MID_OUTPUT_COLUMN_LIST: i32 = 13;
const MID_QUERY_STMT_IS_VALUE_TABLE: i32 = 9;

const SVC_RESOLVED_OUTPUT_COLUMN: i32 = 1307;
const MID_OUTPUT_COLUMN_GET_COLUMN: i32 = 6;
const MID_OUTPUT_COLUMN_NAME: i32 = 8;

const SVC_RESOLVED_COLUMN: i32 = 915;
const MID_COLUMN_ID: i32 = 8;
const MID_COLUMN_NAME: i32 = 9;
const MID_COLUMN_TABLE_NAME: i32 = 11;
const MID_COLUMN_TYPE: i32 = 13;

const SVC_TYPE: i32 = 1559;
const MID_TYPE_NAME: i32 = 89;
/// `ProductMode::PRODUCT_INTERNAL` (1): the fixed mode for rendering the type
/// name that literal-value dispatch matches on, independent of display mode.
const PRODUCT_MODE_INTERNAL: i32 = 1;

/// A column in a query's output schema.
///
/// Produced by [`Module::analyze_output_columns`]; holds only owned data, so it
/// outlives the analysis that created it.
#[derive(Debug, Clone)]
pub struct OutputColumn {
    name: String,
    type_name: String,
    id: i32,
}

impl OutputColumn {
    /// The output column's name (its alias, or the source column name).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The resolved type name (e.g. `INT64`, `STRING`).
    #[must_use]
    pub fn type_name(&self) -> &str {
        &self.type_name
    }

    /// The unique id of the column this output exposes.
    ///
    /// `GoogleSQL` assigns every resolved column a distinct positive id; this is
    /// the id of the underlying column, letting callers link an output column to
    /// the [`ColumnReference`]s that read the same column elsewhere in the tree.
    #[must_use]
    pub const fn id(&self) -> i32 {
        self.id
    }
}

/// A resolved column, as read by a `ResolvedColumnRef` node or produced by
/// another node of a [`ResolvedNode`] tree.
///
/// Holds only owned data, so it outlives the analysis that produced it.
#[derive(Debug, Clone)]
pub struct ColumnReference {
    table: String,
    name: String,
    id: i32,
}

impl ColumnReference {
    /// The name of the table (or scan) that produces the column.
    ///
    /// For a column read from a user table this is that table's name; for a
    /// column produced by an intermediate scan (a projection, aggregation, …)
    /// the analyzer supplies a synthetic name such as `$query` or `$aggregate`.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// The column's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The column's unique id within the query.
    ///
    /// `GoogleSQL` assigns every resolved column a distinct positive id, so this
    /// disambiguates columns that share a name — for example the `id` columns of
    /// two separate scans of the same table in a self-join carry different ids.
    #[must_use]
    pub const fn id(&self) -> i32 {
        self.id
    }
}

/// The constant a `ResolvedLiteral` node carries.
///
/// Only the common scalar types are modelled. Marked `#[non_exhaustive]` because
/// `GoogleSQL` has more literal types than are represented here; adding a variant
/// later must not be a breaking change for callers that match on it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum LiteralValue {
    /// An `INT64` constant.
    Int64(i64),
    /// An `INT32` constant.
    Int32(i32),
    /// A `UINT32` constant.
    Uint32(u32),
    /// A `UINT64` constant.
    Uint64(u64),
    /// A `FLOAT` constant (32-bit).
    Float(f32),
    /// A `BOOL` constant.
    Bool(bool),
    /// A `STRING` constant.
    String(String),
    /// A `DOUBLE` constant.
    Double(f64),
    /// A `BYTES` constant, as its raw (possibly non-UTF-8) bytes.
    Bytes(Vec<u8>),
    /// A `DATE` constant, as the number of days since the 1970-01-01 epoch.
    Date(i32),
    /// A `TIMESTAMP` constant, as the number of microseconds since the
    /// 1970-01-01 epoch.
    Timestamp(i64),
    /// A `NUMERIC` constant, as `GoogleSQL`'s canonical decimal text (e.g. `1.5`).
    /// Fixed-point NUMERIC has no lossless primitive representation, so its exact
    /// value is carried as the string form `GoogleSQL` prints.
    Numeric(String),
    /// A `DATETIME` constant, as `GoogleSQL`'s canonical text (e.g.
    /// `2020-01-02 03:04:05`).
    Datetime(String),
    /// A `TIME` constant, as `GoogleSQL`'s canonical text (e.g. `03:04:05`).
    Time(String),
    /// An `INTERVAL` constant, as `GoogleSQL`'s canonical text in
    /// `<years>-<months> <days> <hours>:<minutes>:<seconds>` form (e.g.
    /// `0-0 1 0:0:0` for one day).
    Interval(String),
    /// An `ARRAY` constant, holding its element values in order. Each element is
    /// itself a [`LiteralValue`], so nested arrays and structs recurse.
    Array(Vec<Self>),
    /// A `STRUCT` constant, holding its fields as `(name, value)` pairs in order.
    /// A field of an anonymous struct (e.g. the tuple `(1, 'x')`) has an empty
    /// name. Each field value is itself a [`LiteralValue`].
    Struct(Vec<(String, Self)>),
    /// A `RANGE` constant, holding its half-open `[start, end)` bounds. Each
    /// bound is a [`LiteralValue`] of the range's element type, or
    /// [`Null`](LiteralValue::Null) when the bound is unbounded.
    Range {
        /// The inclusive lower bound, or [`Null`](LiteralValue::Null) if
        /// unbounded.
        start: Box<Self>,
        /// The exclusive upper bound, or [`Null`](LiteralValue::Null) if
        /// unbounded.
        end: Box<Self>,
    },
    /// A `JSON` constant, as the normalized JSON text `GoogleSQL` prints (e.g.
    /// `{"a":1}`).
    Json(String),
    /// A `NULL` constant. Its resolved type is still available through the
    /// node's [`type_name`](ResolvedNode::type_name) (e.g. `INT64` for
    /// `CAST(NULL AS INT64)`); this variant carries no payload because a `NULL`
    /// has no value to read.
    Null,
}

/// The source and target types of a `ResolvedCast` node.
///
/// Carried by cast nodes in a [`ResolvedNode`] tree; holds only owned data, so
/// it outlives the analysis that produced it. Groups the two ends of the
/// conversion (`from_type` → `to_type`), the way [`ColumnReference`] groups a
/// column's table and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastInfo {
    from_type: String,
    to_type: String,
    safe: bool,
}

impl CastInfo {
    /// The resolved type the cast converts from (its operand's type).
    #[must_use]
    pub fn from_type(&self) -> &str {
        &self.from_type
    }

    /// The resolved type the cast converts to (the cast's own type).
    #[must_use]
    pub fn to_type(&self) -> &str {
        &self.to_type
    }

    /// Whether the cast returns `NULL` on a failed conversion instead of
    /// erroring, i.e. whether it is a `SAFE_CAST`. A plain `CAST` reports
    /// `false`.
    #[must_use]
    pub const fn is_safe(&self) -> bool {
        self.safe
    }
}

/// The kind of a `ResolvedJoinScan`.
///
/// Marked `#[non_exhaustive]` because `GoogleSQL` may report join kinds beyond
/// these (e.g. semi/anti joins from array or `IN` subquery rewrites); adding a
/// variant later must not be a breaking change for callers that match on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum JoinType {
    /// `INNER JOIN` (also a comma/cross join with an `ON`/`USING` condition).
    Inner,
    /// `LEFT [OUTER] JOIN`.
    Left,
    /// `RIGHT [OUTER] JOIN`.
    Right,
    /// `FULL [OUTER] JOIN`.
    Full,
}

/// How a function call handles a runtime evaluation error.
///
/// Marked `#[non_exhaustive]` for parity with [`JoinType`]. A value `GoogleSQL`
/// reports that has no variant here is not mapped to [`Default`](Self::Default):
/// building the tree fails with [`Error::Protocol`], as for an unknown join kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorMode {
    /// A plain call: an evaluation error fails the query.
    Default,
    /// A `SAFE.` call: an evaluation error yields `NULL`.
    Safe,
}

/// The kind of a `ResolvedSetOperationScan`.
///
/// Each SQL set operator has an `ALL` form (keeps duplicates) and a `DISTINCT`
/// form (removes them); a bare `UNION`/`INTERSECT`/`EXCEPT` is the `DISTINCT`
/// form. Marked `#[non_exhaustive]` for parity with [`JoinType`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetOperation {
    /// `UNION ALL`.
    UnionAll,
    /// `UNION [DISTINCT]`.
    UnionDistinct,
    /// `INTERSECT ALL`.
    IntersectAll,
    /// `INTERSECT [DISTINCT]`.
    IntersectDistinct,
    /// `EXCEPT ALL`.
    ExceptAll,
    /// `EXCEPT [DISTINCT]`.
    ExceptDistinct,
}

/// The conflict-handling mode of a `ResolvedInsertStmt`.
///
/// A plain `INSERT` is [`Error`](Self::Error); the `OR IGNORE` / `OR REPLACE`
/// / `OR UPDATE` prefixes select the other modes. Marked `#[non_exhaustive]`
/// for parity with [`SetOperation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InsertMode {
    /// A plain `INSERT` (`OR ERROR`): a row conflict is an error.
    Error,
    /// `INSERT OR IGNORE`: conflicting rows are skipped.
    Ignore,
    /// `INSERT OR REPLACE`: conflicting rows are replaced.
    Replace,
    /// `INSERT OR UPDATE`: conflicting rows are updated.
    Update,
}

/// The existence-handling mode of a CREATE statement (e.g. a
/// `ResolvedCreateTableStmt`).
///
/// A plain `CREATE` is [`Default`](Self::Default); `OR REPLACE` and
/// `IF NOT EXISTS` select the other modes. Marked `#[non_exhaustive]` for
/// parity with [`InsertMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CreateMode {
    /// A plain `CREATE`: creating an existing object is an error.
    Default,
    /// `CREATE OR REPLACE`: an existing object is replaced.
    OrReplace,
    /// `CREATE IF NOT EXISTS`: creation is skipped if the object exists.
    IfNotExists,
}

/// The action a `MERGE` `WHEN` clause performs on a matched (or unmatched) row.
///
/// Marked `#[non_exhaustive]` for parity with the other resolved-tree enums.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MergeAction {
    /// `THEN INSERT ...`: a new row is inserted.
    Insert,
    /// `THEN UPDATE SET ...`: the matched row is updated.
    Update,
    /// `THEN DELETE`: the matched row is deleted.
    Delete,
}

/// Which rows a `MERGE` `WHEN` clause applies to.
///
/// Marked `#[non_exhaustive]` for parity with the other resolved-tree enums.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MergeMatch {
    /// `WHEN MATCHED`: a source row that matched a target row.
    Matched,
    /// `WHEN NOT MATCHED BY SOURCE`: a target row with no matching source row.
    NotMatchedBySource,
    /// `WHEN NOT MATCHED [BY TARGET]`: a source row with no matching target row.
    NotMatchedByTarget,
}

/// The kind of a `ResolvedSubqueryExpr`.
///
/// Marked `#[non_exhaustive]` because `GoogleSQL` also defines `LIKE ANY`/`LIKE
/// ALL` subquery forms; this wasm build rejects that syntax, so those variants
/// are omitted until they can be produced and their wire values verified.
/// Adding one later must not be a breaking change for callers that match on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubqueryKind {
    /// A scalar subquery `(SELECT ...)`, yielding a single value.
    Scalar,
    /// An `ARRAY(SELECT ...)` subquery, yielding an array.
    Array,
    /// An `EXISTS(SELECT ...)` subquery, yielding a bool.
    Exists,
    /// An `x IN (SELECT ...)` subquery, yielding a bool.
    In,
}

/// The row counts of a `ResolvedLimitOffsetScan`.
///
/// Carried by limit/offset scan nodes in a [`ResolvedNode`] tree; holds only
/// owned data. Each field is the constant value of its clause when that clause
/// is an `INT64` literal, and `None` when the clause is absent (a bare `LIMIT`
/// has no offset) or its value is not an integer literal (e.g. a query
/// parameter such as `LIMIT @n`). Groups the two related counts the way
/// [`CastInfo`] groups a cast's two ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitOffset {
    limit: Option<i64>,
    offset: Option<i64>,
}

impl LimitOffset {
    /// The `LIMIT` row count, or `None` if it is not an `INT64` literal.
    #[must_use]
    pub const fn limit(&self) -> Option<i64> {
        self.limit
    }

    /// The `OFFSET` row count, or `None` if there is no `OFFSET` clause or its
    /// value is not an `INT64` literal.
    #[must_use]
    pub const fn offset(&self) -> Option<i64> {
        self.offset
    }
}

/// A node in the analyzer's resolved AST.
///
/// Produced by [`Module::resolved_tree`]; a self-contained tree that holds each
/// node's kind, its resolved type (for expression nodes), the column it reads
/// (for column-reference nodes), the table it scans (for table-scan nodes), the
/// conversion it performs (for cast nodes), the parameter it references (for
/// parameter nodes), and its children, so it outlives the analysis that built
/// it. Use [`Module::analyze_output_columns`] or [`Module::referenced_tables`]
/// for the schema and lineage details this structural view omits.
#[derive(Debug, Clone)]
pub struct ResolvedNode {
    kind: String,
    type_name: Option<String>,
    column_ref: Option<ColumnReference>,
    literal_value: Option<LiteralValue>,
    has_explicit_type: Option<bool>,
    function_name: Option<String>,
    error_mode: Option<ErrorMode>,
    table_name: Option<String>,
    cast: Option<CastInfo>,
    parameter_name: Option<String>,
    argument_count: Option<usize>,
    scan_columns: Option<Vec<String>>,
    column_list: Option<Vec<ColumnReference>>,
    column: Option<ColumnReference>,
    output_name: Option<String>,
    alias: Option<String>,
    column_index_list: Option<Vec<i32>>,
    distinct: Option<bool>,
    join_type: Option<JoinType>,
    has_using: Option<bool>,
    is_descending: Option<bool>,
    is_correlated: Option<bool>,
    set_operation: Option<SetOperation>,
    subquery_kind: Option<SubqueryKind>,
    group_by_columns: Option<Vec<String>>,
    aggregate_columns: Option<Vec<String>>,
    limit_offset: Option<LimitOffset>,
    with_query_name: Option<String>,
    is_value_table: Option<bool>,
    struct_field_index: Option<i32>,
    array_element_name: Option<String>,
    is_outer: Option<bool>,
    project_columns: Option<Vec<String>>,
    computed_column_name: Option<String>,
    column_definition_name: Option<String>,
    column_definition_type: Option<String>,
    insert_mode: Option<InsertMode>,
    insert_columns: Option<Vec<String>>,
    create_mode: Option<CreateMode>,
    merge_action: Option<MergeAction>,
    merge_match: Option<MergeMatch>,
    parse_location: Option<Range<usize>>,
    children: Vec<Self>,
}

impl ResolvedNode {
    /// A node with only its kind and type set; the kind-gated attributes and
    /// children are filled in afterwards by `Module::build_resolved_node`.
    const fn bare(kind: String, type_name: Option<String>) -> Self {
        Self {
            kind,
            type_name,
            column_ref: None,
            literal_value: None,
            has_explicit_type: None,
            function_name: None,
            error_mode: None,
            table_name: None,
            cast: None,
            parameter_name: None,
            argument_count: None,
            scan_columns: None,
            column_list: None,
            column: None,
            output_name: None,
            alias: None,
            column_index_list: None,
            distinct: None,
            join_type: None,
            has_using: None,
            is_descending: None,
            is_correlated: None,
            set_operation: None,
            subquery_kind: None,
            group_by_columns: None,
            aggregate_columns: None,
            limit_offset: None,
            with_query_name: None,
            is_value_table: None,
            struct_field_index: None,
            array_element_name: None,
            is_outer: None,
            project_columns: None,
            computed_column_name: None,
            column_definition_name: None,
            column_definition_type: None,
            insert_mode: None,
            insert_columns: None,
            create_mode: None,
            merge_action: None,
            merge_match: None,
            parse_location: None,
            children: Vec::new(),
        }
    }

    /// The node's kind (e.g. `ResolvedQueryStmt`, `ResolvedTableScan`).
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The node's resolved type name (e.g. `INT64`, `STRING`), or `None` for
    /// nodes that are not expressions (scans, statements, and other structural
    /// nodes carry no type).
    #[must_use]
    pub fn type_name(&self) -> Option<&str> {
        self.type_name.as_deref()
    }

    /// The column this node reads, or `None` if it is not a `ResolvedColumnRef`.
    #[must_use]
    pub const fn column_ref(&self) -> Option<&ColumnReference> {
        self.column_ref.as_ref()
    }

    /// The constant this node carries, or `None` if it is not a `ResolvedLiteral`
    /// (or its type is one this crate does not yet model).
    #[must_use]
    pub const fn literal_value(&self) -> Option<&LiteralValue> {
        self.literal_value.as_ref()
    }

    /// Whether this literal's type was stated explicitly (e.g. via a `CAST`)
    /// rather than inferred from the constant, or `None` if it is not a
    /// `ResolvedLiteral`. `SELECT CAST(NULL AS INT64)` yields `Some(true)`,
    /// while a bare `SELECT 1` yields `Some(false)`.
    #[must_use]
    pub const fn has_explicit_type(&self) -> Option<bool> {
        self.has_explicit_type
    }

    /// The name of the function this node invokes (e.g. `$add`, `lower`,
    /// `count`), or `None` if it is not a function call. Covers scalar
    /// (`ResolvedFunctionCall`), aggregate (`ResolvedAggregateFunctionCall`) and
    /// analytic (`ResolvedAnalyticFunctionCall`) calls; use
    /// [`kind`](Self::kind) to tell them apart.
    #[must_use]
    pub fn function_name(&self) -> Option<&str> {
        self.function_name.as_deref()
    }

    /// Whether this node's function call was written with the `SAFE.` prefix,
    /// or `None` if it is not a function call. Covers the same calls as
    /// [`function_name`](Self::function_name). Functions that are safe by name,
    /// such as `SAFE_DIVIDE`, report [`ErrorMode::Default`].
    #[must_use]
    pub const fn error_mode(&self) -> Option<ErrorMode> {
        self.error_mode
    }

    /// Whether this node is an aggregate function call (e.g. `COUNT`, `SUM`), as
    /// opposed to a scalar call, an analytic call (`SUM(x) OVER ()`) or a
    /// non-call node.
    #[must_use]
    pub fn is_aggregate(&self) -> bool {
        self.kind == KIND_AGGREGATE_FUNCTION_CALL
    }

    /// The catalog name of the table this node scans, or `None` if it is not a
    /// `ResolvedTableScan`. This is the physical table's name, not any query alias.
    #[must_use]
    pub fn table_name(&self) -> Option<&str> {
        self.table_name.as_deref()
    }

    /// The names of the columns this node's table scan produces, or `None` if it
    /// is not a `ResolvedTableScan`. Because [`Module::resolved_tree`] does not
    /// prune columns, this lists every column of the scanned table, not only the
    /// ones the query references (use [`Module::referenced_tables`] for the
    /// referenced-only, query-wide view).
    #[must_use]
    pub fn scan_columns(&self) -> Option<&[String]> {
        self.scan_columns.as_deref()
    }

    /// The columns this node produces, or `None` if it is not a scan. Every
    /// [`column_ref`](Self::column_ref) that reads one of them carries the same
    /// [`id`](ColumnReference::id).
    #[must_use]
    pub fn column_list(&self) -> Option<&[ColumnReference]> {
        self.column_list.as_deref()
    }

    /// The column this node defines (`ResolvedComputedColumn`) or exposes in the
    /// query result (`ResolvedOutputColumn`), or `None` for any other node.
    #[must_use]
    pub const fn column(&self) -> Option<&ColumnReference> {
        self.column.as_ref()
    }

    /// The name of this column in the query result, or `None` if it is not a
    /// `ResolvedOutputColumn`.
    #[must_use]
    pub fn output_name(&self) -> Option<&str> {
        self.output_name.as_deref()
    }

    /// The query alias of this node's table scan, or `None` if it is not a
    /// `ResolvedTableScan`. This is the name given with `AS` (e.g. `u` in
    /// `FROM users AS u`); it is empty when the scan has no explicit alias.
    /// See [`table_name`](Self::table_name) for the underlying table's name.
    #[must_use]
    pub fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }

    /// The ordinal position of each scanned column within the base table, aligned
    /// with [`scan_columns`](Self::scan_columns), or `None` if this node is not a
    /// `ResolvedTableScan`. For example, a scan of a table whose columns are
    /// `(id, name)` reports `[0, 1]`.
    #[must_use]
    pub fn column_index_list(&self) -> Option<&[i32]> {
        self.column_index_list.as_deref()
    }

    /// The source and target types of this node's cast, or `None` if it is not a
    /// `ResolvedCast`.
    #[must_use]
    pub const fn cast(&self) -> Option<&CastInfo> {
        self.cast.as_ref()
    }

    /// The name of the query parameter this node references (e.g. `p` for `@p`),
    /// or `None` if it is not a `ResolvedParameter`.
    #[must_use]
    pub fn parameter_name(&self) -> Option<&str> {
        self.parameter_name.as_deref()
    }

    /// The number of value arguments this node's function call takes, or `None`
    /// if it is not a function call. Covers scalar (`ResolvedFunctionCall`),
    /// aggregate (`ResolvedAggregateFunctionCall`) and analytic
    /// (`ResolvedAnalyticFunctionCall`) calls. For a scalar call this equals
    /// `children().len()`, but an aggregate or analytic call may carry extra
    /// modifier children (e.g. `ORDER BY`), so this counts only the value
    /// arguments.
    #[must_use]
    pub const fn argument_count(&self) -> Option<usize> {
        self.argument_count
    }

    /// Whether this node's aggregate or analytic function call applies DISTINCT
    /// (e.g. `COUNT(DISTINCT x)`), or `None` for any other node. Scalar function
    /// calls never carry DISTINCT, so they report `None`, not `Some(false)`.
    #[must_use]
    pub const fn distinct(&self) -> Option<bool> {
        self.distinct
    }

    /// The kind of this node's join (INNER/LEFT/RIGHT/FULL), or `None` if it is
    /// not a `ResolvedJoinScan`.
    #[must_use]
    pub const fn join_type(&self) -> Option<JoinType> {
        self.join_type
    }

    /// Whether this node's join was written with a `USING` clause, or `None` if
    /// it is not a `ResolvedJoinScan`. `Some(false)` covers both an `ON` join and
    /// a comma/cross join; only `JOIN ... USING (...)` yields `Some(true)`.
    #[must_use]
    pub const fn has_using(&self) -> Option<bool> {
        self.has_using
    }

    /// Whether this ORDER BY item sorts descending (`DESC`), or `None` if it is
    /// not a `ResolvedOrderByItem`. Ascending is the default, so an item written
    /// without `ASC`/`DESC` reports `Some(false)`.
    #[must_use]
    pub const fn is_descending(&self) -> Option<bool> {
        self.is_descending
    }

    /// Whether this column reference reads a column from an enclosing query (a
    /// correlated reference, as in a correlated subquery), or `None` if it is
    /// not a `ResolvedColumnRef`. A reference to a column of its own query
    /// reports `Some(false)`.
    #[must_use]
    pub const fn is_correlated(&self) -> Option<bool> {
        self.is_correlated
    }

    /// The set operator this node applies (`UNION`/`INTERSECT`/`EXCEPT`, in its
    /// `ALL` or `DISTINCT` form), or `None` if it is not a
    /// `ResolvedSetOperationScan`.
    #[must_use]
    pub const fn set_operation(&self) -> Option<SetOperation> {
        self.set_operation
    }

    /// The kind of subquery this node is (scalar/`ARRAY`/`EXISTS`/`IN`), or
    /// `None` if it is not a `ResolvedSubqueryExpr`.
    #[must_use]
    pub const fn subquery_kind(&self) -> Option<SubqueryKind> {
        self.subquery_kind
    }

    /// The names of this node's `GROUP BY` columns, or `None` if it is not a
    /// `ResolvedAggregateScan`. Grouping keys keep the order they are written;
    /// an aggregate scan with no keys (a bare aggregate such as
    /// `SELECT COUNT(*)`) reports `Some([])`.
    #[must_use]
    pub fn group_by_columns(&self) -> Option<&[String]> {
        self.group_by_columns.as_deref()
    }

    /// The names of this node's aggregate output columns (one per aggregate,
    /// such as the `COUNT(*)` in `SELECT COUNT(*) ... GROUP BY ...`), or `None`
    /// if it is not a `ResolvedAggregateScan`. Each name is synthetic (e.g.
    /// `$agg1`); a scan that computes no aggregates reports `Some([])`.
    #[must_use]
    pub fn aggregate_columns(&self) -> Option<&[String]> {
        self.aggregate_columns.as_deref()
    }

    /// The `LIMIT`/`OFFSET` row counts of this node, or `None` if it is not a
    /// `ResolvedLimitOffsetScan`.
    #[must_use]
    pub const fn limit_offset(&self) -> Option<&LimitOffset> {
        self.limit_offset.as_ref()
    }

    /// The name of the CTE this node defines or reads (the `t` in
    /// `WITH t AS (...)`, or in a `... FROM t` that references it), or `None` if
    /// it is neither a `ResolvedWithEntry` nor a `ResolvedWithRefScan`. Use
    /// [`kind`](Self::kind) to tell a definition from a reference.
    #[must_use]
    pub fn with_query_name(&self) -> Option<&str> {
        self.with_query_name.as_deref()
    }

    /// Whether this statement produces a value table (each row is a single
    /// unnamed value rather than a named-column row, as with `SELECT AS VALUE`),
    /// or `None` if it is not a `ResolvedQueryStmt`.
    #[must_use]
    pub const fn is_value_table(&self) -> Option<bool> {
        self.is_value_table
    }

    /// The zero-based position of the struct field this node reads (e.g. `1` for
    /// `.b` in `STRUCT(1 AS a, 2 AS b).b`), or `None` if it is not a
    /// `ResolvedGetStructField`.
    #[must_use]
    pub const fn struct_field_index(&self) -> Option<i32> {
        self.struct_field_index
    }

    /// The name of the column each array element is bound to (the `x` in
    /// `UNNEST(...) AS x`), or `None` if this node is not a `ResolvedArrayScan`.
    #[must_use]
    pub fn array_element_name(&self) -> Option<&str> {
        self.array_element_name.as_deref()
    }

    /// Whether this array scan keeps input rows whose array is empty or `NULL`
    /// (`true` for `LEFT JOIN UNNEST(...)`, `false` for a plain `FROM UNNEST`),
    /// or `None` if this node is not a `ResolvedArrayScan`.
    #[must_use]
    pub const fn is_outer(&self) -> Option<bool> {
        self.is_outer
    }

    /// The names of the columns this node's projection produces — both columns
    /// passed through from its input and columns computed by the `SELECT` list —
    /// or `None` if it is not a `ResolvedProjectScan`.
    #[must_use]
    pub fn project_columns(&self) -> Option<&[String]> {
        self.project_columns.as_deref()
    }

    /// The name of the column this node defines (the `n` in `id + 1 AS n`), or
    /// `None` if it is not a `ResolvedComputedColumn`. A computed column pairs a
    /// `SELECT`- or `GROUP BY`-list expression with the column that names its
    /// result; this is that column's name.
    #[must_use]
    pub fn computed_column_name(&self) -> Option<&str> {
        self.computed_column_name.as_deref()
    }

    /// The name of the column this node declares (the `a` in
    /// `CREATE TABLE t (a INT64)`), or `None` if it is not a
    /// `ResolvedColumnDefinition`. A `CREATE TABLE` statement carries one such
    /// node per declared column.
    #[must_use]
    pub fn column_definition_name(&self) -> Option<&str> {
        self.column_definition_name.as_deref()
    }

    /// The declared type of the column this node defines (the `INT64` in
    /// `CREATE TABLE t (a INT64)`), rendered as a type name, or `None` if it is
    /// not a `ResolvedColumnDefinition`. Pairs with
    /// [`column_definition_name`](Self::column_definition_name) to recover a
    /// `CREATE TABLE` column's full `name type` declaration.
    #[must_use]
    pub fn column_definition_type(&self) -> Option<&str> {
        self.column_definition_type.as_deref()
    }

    /// The conflict-handling mode of this node, or `None` if it is not a
    /// `ResolvedInsertStmt`. A plain `INSERT` reports [`InsertMode::Error`];
    /// the `OR IGNORE` / `OR REPLACE` / `OR UPDATE` prefixes report the others.
    #[must_use]
    pub const fn insert_mode(&self) -> Option<InsertMode> {
        self.insert_mode
    }

    /// The names of the columns this node's INSERT writes into (the `(id)` in
    /// `INSERT INTO t (id) ...`), or `None` if it is not a `ResolvedInsertStmt`.
    /// This is the explicit target-column list, a subset of the table's columns,
    /// distinct from the table scan's full column set.
    #[must_use]
    pub fn insert_columns(&self) -> Option<&[String]> {
        self.insert_columns.as_deref()
    }

    /// The existence-handling mode of this node, or `None` if it is not a
    /// `ResolvedCreateTableStmt`. A plain `CREATE TABLE` reports
    /// [`CreateMode::Default`]; `CREATE OR REPLACE` and `CREATE ... IF NOT
    /// EXISTS` report the others.
    #[must_use]
    pub const fn create_mode(&self) -> Option<CreateMode> {
        self.create_mode
    }

    /// The action this `MERGE` `WHEN` clause performs, or `None` if it is not a
    /// `ResolvedMergeWhen`. Pairs with [`merge_match`](Self::merge_match): a
    /// clause's action (`INSERT`/`UPDATE`/`DELETE`) and the rows it applies to
    /// are independent.
    #[must_use]
    pub const fn merge_action(&self) -> Option<MergeAction> {
        self.merge_action
    }

    /// Which rows this `MERGE` `WHEN` clause applies to, or `None` if it is not
    /// a `ResolvedMergeWhen`. `WHEN MATCHED` reports [`MergeMatch::Matched`];
    /// the `NOT MATCHED BY SOURCE` / `BY TARGET` forms report the others.
    #[must_use]
    pub const fn merge_match(&self) -> Option<MergeMatch> {
        self.merge_match
    }

    /// The byte range this node spans within the analyzed SQL, or `None` if the
    /// analyzer recorded no location for it. [`Module::resolved_tree`] requests
    /// full-node-scope location recording, but synthetic nodes with no source
    /// text (e.g. a wrapping projection) still report `None`. The range indexes
    /// the same SQL string passed to `resolved_tree`.
    #[must_use]
    pub fn parse_location(&self) -> Option<Range<usize>> {
        self.parse_location.clone()
    }

    /// The child nodes, in the order the analyzer reports them.
    #[must_use]
    pub fn children(&self) -> &[Self] {
        &self.children
    }
}

/// A table a query reads, with the columns it actually references.
///
/// Produced by [`Module::referenced_tables`]; holds only owned data.
#[derive(Debug, Clone)]
pub struct TableRef {
    name: String,
    columns: Vec<String>,
}

impl TableRef {
    /// The referenced table's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The columns read from this table, in the order first encountered.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }
}

impl Module {
    /// Extracts the output column schema from an `AnalyzerOutput` handle.
    ///
    /// Returns an empty vec for statements that are not queries (a query is the
    /// only kind with an output schema), so the caller need not special-case them.
    pub(crate) fn output_columns(
        &mut self,
        analyzer_output: u64,
    ) -> Result<Vec<OutputColumn>, Error> {
        if analyzer_output == 0 {
            return Ok(Vec::new());
        }
        let statement =
            self.rpc_handle(SVC_ANALYZER_OUTPUT, MID_RESOLVED_STATEMENT, analyzer_output)?;
        if statement == 0 || self.node_kind(statement)? != KIND_QUERY_STMT {
            return Ok(Vec::new());
        }

        let column_resp =
            self.invoke_handle(SVC_RESOLVED_QUERY_STMT, MID_OUTPUT_COLUMN_LIST, statement)?;
        check_error(&column_resp)?;

        pb::read_handles_at_field(&column_resp, 1)?
            .into_iter()
            .map(|column| self.output_column(column))
            .collect()
    }

    /// Reads one `ResolvedOutputColumn`: its name and its column's resolved type.
    fn output_column(&mut self, output_column: u64) -> Result<OutputColumn, Error> {
        let name = self.rpc_string(
            SVC_RESOLVED_OUTPUT_COLUMN,
            MID_OUTPUT_COLUMN_NAME,
            output_column,
        )?;
        let column = self.rpc_handle(
            SVC_RESOLVED_OUTPUT_COLUMN,
            MID_OUTPUT_COLUMN_GET_COLUMN,
            output_column,
        )?;
        let type_handle = self.rpc_handle(SVC_RESOLVED_COLUMN, MID_COLUMN_TYPE, column)?;
        let type_name = self.type_debug_string(type_handle)?;
        // column_id is always positive; the proto3 zero default never occurs.
        let id = self.rpc_int32(SVC_RESOLVED_COLUMN, MID_COLUMN_ID, column)?;
        Ok(OutputColumn {
            name,
            type_name,
            id,
        })
    }

    /// Extracts the inferred type name of an expression from an `AnalyzerOutput`
    /// handle produced by `AnalyzeExpression`.
    ///
    /// The output of expression analysis is a single `ResolvedExpr` (rather than
    /// a `ResolvedStatement`), whose `Type()` gives the expression's resolved
    /// type. A successful analysis always yields both, so a missing expression or
    /// type is a protocol error rather than an empty result.
    pub(crate) fn expression_type(&mut self, analyzer_output: u64) -> Result<String, Error> {
        if analyzer_output == 0 {
            return Err(Error::Protocol(
                "analyzer produced no expression output".into(),
            ));
        }
        let expr = self.rpc_handle(SVC_ANALYZER_OUTPUT, MID_RESOLVED_EXPR, analyzer_output)?;
        if expr == 0 {
            return Err(Error::Protocol(
                "analyzer output has no resolved expression".into(),
            ));
        }
        let type_handle = self.rpc_handle(SVC_RESOLVED_EXPR, MID_EXPR_TYPE, expr)?;
        if type_handle == 0 {
            return Err(Error::Protocol("resolved expression has no type".into()));
        }
        self.type_debug_string(type_handle)
    }

    /// Extracts the inferred type name of each undeclared positional parameter
    /// from an `AnalyzerOutput`, in positional order.
    ///
    /// `AnalyzerOutput::UndeclaredPositionalParameters` returns the parameters'
    /// types as a repeated field of type handles (element `i` is the type of the
    /// `?` at position `i + 1`); each is rendered to its name. A statement with no
    /// parameters yields an empty vec.
    pub(crate) fn undeclared_positional_parameters(
        &mut self,
        analyzer_output: u64,
    ) -> Result<Vec<String>, Error> {
        if analyzer_output == 0 {
            return Ok(Vec::new());
        }
        let resp = self.invoke_handle(
            SVC_ANALYZER_OUTPUT,
            MID_UNDECLARED_POSITIONAL_PARAMETERS,
            analyzer_output,
        )?;
        check_error(&resp)?;
        pb::read_handles_at_field(&resp, 1)?
            .into_iter()
            .map(|type_handle| self.type_debug_string(type_handle))
            .collect()
    }

    /// Extracts the resolved type name from the `Type` handle produced by
    /// `AnalyzeType`.
    ///
    /// Unlike statement/expression analysis, the field-2 handle is the resolved
    /// `Type` itself (not an `AnalyzerOutput`), so this reads its debug string
    /// directly. A successful analysis always yields a type, so a null handle is
    /// a protocol error.
    pub(crate) fn resolved_type_name(&mut self, type_handle: u64) -> Result<String, Error> {
        if type_handle == 0 {
            return Err(Error::Protocol("analyzer produced no resolved type".into()));
        }
        self.type_debug_string(type_handle)
    }

    /// Collects the tables a resolved statement reads, with referenced columns.
    ///
    /// Returns an empty vec for statements that read no tables.
    pub(crate) fn referenced_tables_of(
        &mut self,
        analyzer_output: u64,
    ) -> Result<Vec<TableRef>, Error> {
        if analyzer_output == 0 {
            return Ok(Vec::new());
        }
        let statement =
            self.rpc_handle(SVC_ANALYZER_OUTPUT, MID_RESOLVED_STATEMENT, analyzer_output)?;
        if statement == 0 {
            return Ok(Vec::new());
        }

        let mut tables = Vec::new();
        self.collect_table_scans(statement, &mut tables)?;
        Ok(tables)
    }

    /// Builds a self-contained [`ResolvedNode`] tree from an `AnalyzerOutput`.
    ///
    /// Returns `None` for a statement that produces no resolved output, so the
    /// caller can distinguish "analyzed, but nothing to walk" from an error.
    pub(crate) fn resolved_tree_of(
        &mut self,
        analyzer_output: u64,
    ) -> Result<Option<ResolvedNode>, Error> {
        if analyzer_output == 0 {
            return Ok(None);
        }
        let statement =
            self.rpc_handle(SVC_ANALYZER_OUTPUT, MID_RESOLVED_STATEMENT, analyzer_output)?;
        if statement == 0 {
            return Ok(None);
        }
        self.build_resolved_node(statement).map(Some)
    }

    /// Reads a kind-gated node attribute: runs `read` and wraps its result in
    /// `Some` when `cond` holds, otherwise yields `None` without an RPC round
    /// trip. Keeps [`build_resolved_node`](Self::build_resolved_node) free of
    /// the repeated `if cond { Some(..?) } else { None }` boilerplate.
    fn read_if<T>(
        &mut self,
        cond: bool,
        read: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        if cond {
            Ok(Some(read(self)?))
        } else {
            Ok(None)
        }
    }

    /// Recursively copies `node`'s kind, resolved type, and children into an
    /// owned tree.
    fn build_resolved_node(&mut self, node: u64) -> Result<ResolvedNode, Error> {
        let kind = self.node_kind(node)?;
        let type_name = self.node_type_name(node)?;
        let mut out = ResolvedNode::bare(kind.clone(), type_name);

        self.fill_expression_attributes(node, &kind, &mut out)?;
        self.fill_scan_attributes(node, &kind, &mut out)?;
        self.fill_statement_attributes(node, &kind, &mut out)?;
        // A location can attach to any resolved node, so this is not gated on kind.
        out.parse_location = self.node_parse_location(node)?;

        let child_ptrs = self.child_nodes(node)?;
        out.children.reserve(child_ptrs.len());
        for child in child_ptrs {
            if child != 0 {
                out.children.push(self.build_resolved_node(child)?);
            }
        }
        Ok(out)
    }

    /// Fills the attributes of expression-like nodes (column references,
    /// literals, function calls, casts, parameters, ...) that apply to `kind`.
    fn fill_expression_attributes(
        &mut self,
        node: u64,
        kind: &str,
        out: &mut ResolvedNode,
    ) -> Result<(), Error> {
        let is_function_call = matches!(
            kind,
            KIND_FUNCTION_CALL | KIND_AGGREGATE_FUNCTION_CALL | KIND_ANALYTIC_FUNCTION_CALL
        );

        out.column_ref = self.read_if(kind == KIND_COLUMN_REF, |s| s.node_column_ref(node))?;
        out.is_correlated =
            self.read_if(kind == KIND_COLUMN_REF, |s| s.node_is_correlated(node))?;
        if kind == KIND_LITERAL {
            out.literal_value = self.node_literal_value(node)?;
        }
        out.has_explicit_type =
            self.read_if(kind == KIND_LITERAL, |s| s.node_has_explicit_type(node))?;
        out.function_name = self.read_if(is_function_call, |s| s.node_function_name(node))?;
        out.argument_count = self.read_if(is_function_call, |s| s.node_argument_count(node))?;
        out.error_mode = self.read_if(is_function_call, |s| s.node_error_mode(node))?;
        let has_distinct = matches!(
            kind,
            KIND_AGGREGATE_FUNCTION_CALL | KIND_ANALYTIC_FUNCTION_CALL
        );
        out.distinct = self.read_if(has_distinct, |s| s.node_distinct(node))?;
        out.is_descending =
            self.read_if(kind == KIND_ORDER_BY_ITEM, |s| s.node_is_descending(node))?;
        out.subquery_kind =
            self.read_if(kind == KIND_SUBQUERY_EXPR, |s| s.node_subquery_kind(node))?;
        out.struct_field_index = self.read_if(kind == KIND_GET_STRUCT_FIELD, |s| {
            s.rpc_int32(SVC_RESOLVED_GET_STRUCT_FIELD, MID_FIELD_IDX, node)
        })?;
        if kind == KIND_COMPUTED_COLUMN {
            let column = self.node_column_via(
                node,
                SVC_RESOLVED_COMPUTED_COLUMN,
                MID_COMPUTED_COLUMN_COLUMN,
            )?;
            out.computed_column_name = Some(column.name.clone());
            out.column = Some(column);
        } else if kind == KIND_OUTPUT_COLUMN {
            out.column = Some(self.node_column_via(
                node,
                SVC_RESOLVED_OUTPUT_COLUMN,
                MID_OUTPUT_COLUMN_GET_COLUMN,
            )?);
            out.output_name =
                Some(self.rpc_string(SVC_RESOLVED_OUTPUT_COLUMN, MID_OUTPUT_COLUMN_NAME, node)?);
        }
        if kind == KIND_CAST {
            out.cast = self.node_cast(node, out.type_name.as_deref())?;
        }
        out.parameter_name = self.read_if(kind == KIND_PARAMETER, |s| {
            s.rpc_string(SVC_RESOLVED_PARAMETER, MID_PARAMETER_NAME, node)
        })?;
        Ok(())
    }

    /// Fills the attributes of scan nodes (table, join, set-operation,
    /// aggregate, array, project, limit/offset, WITH) that apply to `kind`.
    fn fill_scan_attributes(
        &mut self,
        node: u64,
        kind: &str,
        out: &mut ResolvedNode,
    ) -> Result<(), Error> {
        out.table_name = self.read_if(kind == KIND_TABLE_SCAN, |s| s.node_table_name(node))?;
        // Every `ResolvedScan` subclass, and no other node, is named `...Scan`.
        out.column_list = self.read_if(kind.ends_with("Scan"), |s| s.node_column_list(node))?;
        let names =
            |columns: &Vec<ColumnReference>| columns.iter().map(|c| c.name.clone()).collect();
        if kind == KIND_TABLE_SCAN {
            out.scan_columns = out.column_list.as_ref().map(names);
        } else if kind == KIND_PROJECT_SCAN {
            out.project_columns = out.column_list.as_ref().map(names);
        }
        out.alias = self.read_if(kind == KIND_TABLE_SCAN, |s| s.node_alias(node))?;
        out.column_index_list =
            self.read_if(kind == KIND_TABLE_SCAN, |s| s.node_column_index_list(node))?;
        out.join_type = self.read_if(kind == KIND_JOIN_SCAN, |s| s.node_join_type(node))?;
        out.has_using = self.read_if(kind == KIND_JOIN_SCAN, |s| s.node_has_using(node))?;
        out.set_operation = self.read_if(kind == KIND_SET_OPERATION_SCAN, |s| {
            s.node_set_operation(node)
        })?;
        out.group_by_columns = self.read_if(kind == KIND_AGGREGATE_SCAN, |s| {
            s.node_group_by_columns(node)
        })?;
        out.aggregate_columns = self.read_if(kind == KIND_AGGREGATE_SCAN, |s| {
            s.node_aggregate_columns(node)
        })?;
        out.limit_offset = self.read_if(kind == KIND_LIMIT_OFFSET_SCAN, |s| {
            s.node_limit_offset(node)
        })?;
        out.with_query_name = if kind == KIND_WITH_ENTRY {
            Some(self.rpc_string(SVC_RESOLVED_WITH_ENTRY, MID_WITH_QUERY_NAME, node)?)
        } else if kind == KIND_WITH_REF_SCAN {
            Some(self.rpc_string(
                SVC_RESOLVED_WITH_REF_SCAN,
                MID_WITH_REF_SCAN_QUERY_NAME,
                node,
            )?)
        } else {
            None
        };
        out.array_element_name =
            self.read_if(kind == KIND_ARRAY_SCAN, |s| s.node_array_element_name(node))?;
        out.is_outer = self.read_if(kind == KIND_ARRAY_SCAN, |s| s.node_is_outer(node))?;
        Ok(())
    }

    /// Fills the attributes of statement and DDL/DML nodes (query, column
    /// definition, INSERT, CREATE, MERGE) that apply to `kind`.
    fn fill_statement_attributes(
        &mut self,
        node: u64,
        kind: &str,
        out: &mut ResolvedNode,
    ) -> Result<(), Error> {
        out.is_value_table =
            self.read_if(kind == KIND_QUERY_STMT, |s| s.node_is_value_table(node))?;
        out.column_definition_name = self.read_if(kind == KIND_COLUMN_DEFINITION, |s| {
            s.rpc_string(
                SVC_RESOLVED_COLUMN_DEFINITION,
                MID_COLUMN_DEFINITION_NAME,
                node,
            )
        })?;
        out.column_definition_type = self.read_if(kind == KIND_COLUMN_DEFINITION, |s| {
            s.node_column_definition_type(node)
        })?;
        out.insert_mode = self.read_if(kind == KIND_INSERT_STMT, |s| s.node_insert_mode(node))?;
        out.insert_columns =
            self.read_if(kind == KIND_INSERT_STMT, |s| s.node_insert_columns(node))?;
        out.create_mode = self.read_if(is_create_statement(kind), |s| s.node_create_mode(node))?;
        if kind == KIND_MERGE_WHEN {
            out.merge_action = Some(self.node_merge_action(node)?);
            out.merge_match = Some(self.node_merge_match(node)?);
        }
        Ok(())
    }

    /// Reads the source and target types of a `ResolvedCast` node.
    ///
    /// The cast is an expression, so `to_type` (its own resolved type) is already
    /// known; `expr()` yields the operand, whose type is the `from_type`. Returns
    /// `None` if the operand carries no type, which a real cast never does.
    fn node_cast(&mut self, node: u64, to_type: Option<&str>) -> Result<Option<CastInfo>, Error> {
        let Some(to_type) = to_type else {
            return Ok(None);
        };
        let operand = self.rpc_handle(SVC_RESOLVED_CAST, MID_CAST_EXPR, node)?;
        let Some(from_type) = self.node_type_name(operand)? else {
            return Ok(None);
        };
        let safe = self.node_cast_is_safe(node)?;
        Ok(Some(CastInfo {
            from_type,
            to_type: to_type.to_owned(),
            safe,
        }))
    }

    /// Reads whether a `ResolvedCast` returns `NULL` on error (a `SAFE_CAST`).
    ///
    /// `return_null_on_error()` is a bool; proto3 omits a false value, so a
    /// missing field means a plain `CAST`.
    fn node_cast_is_safe(&mut self, node: u64) -> Result<bool, Error> {
        self.rpc_bool(SVC_RESOLVED_CAST, MID_CAST_RETURN_NULL_ON_ERROR, node)
    }

    /// Reads the catalog name of the table a `ResolvedTableScan` reads.
    ///
    /// `table()` yields the catalog `Table`, whose `Name` is the physical table
    /// name (a query alias renames the scan's output columns, not the table).
    fn node_table_name(&mut self, node: u64) -> Result<String, Error> {
        let table = self.rpc_handle(SVC_RESOLVED_TABLE_SCAN, MID_TABLE_SCAN_TABLE, node)?;
        self.rpc_string(SVC_TABLE, MID_TABLE_NAME, table)
    }

    /// Reads the name of the element column a `ResolvedArrayScan` binds.
    ///
    /// `element_column()` yields the `ResolvedColumn` each array element is bound
    /// to; its `Name` is the alias given in `UNNEST(...) AS name`.
    fn node_array_element_name(&mut self, node: u64) -> Result<String, Error> {
        let column =
            self.rpc_handle(SVC_RESOLVED_ARRAY_SCAN, MID_ARRAY_SCAN_ELEMENT_COLUMN, node)?;
        self.rpc_string(SVC_RESOLVED_COLUMN, MID_COLUMN_NAME, column)
    }

    /// Reads whether a `ResolvedArrayScan` is an outer scan (a `LEFT JOIN`).
    ///
    /// `is_outer()` is a bool on the array scan. proto3 omits a false value, so a
    /// missing field means a plain `FROM UNNEST` that drops empty-array rows.
    fn node_is_outer(&mut self, node: u64) -> Result<bool, Error> {
        self.rpc_bool(SVC_RESOLVED_ARRAY_SCAN, MID_ARRAY_SCAN_IS_OUTER, node)
    }

    /// Reads the `ResolvedColumn`s any `ResolvedScan` produces (`column_list()`
    /// is defined on that base class).
    fn node_column_list(&mut self, node: u64) -> Result<Vec<ColumnReference>, Error> {
        self.scan_column_handles(node)?
            .into_iter()
            .map(|column| self.resolved_column(column))
            .collect()
    }

    /// The `ResolvedColumn` handles of a scan's `column_list()`.
    fn scan_column_handles(&mut self, node: u64) -> Result<Vec<u64>, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_SCAN, MID_SCAN_COLUMN_LIST, node)?;
        check_error(&resp)?;
        Ok(pb::read_handles_at_field(&resp, 1)?)
    }

    /// Reads the query alias of a `ResolvedTableScan`.
    ///
    /// `alias()` is a plain string on the scan; proto3 omits it when empty, so a
    /// missing field means the scan has no explicit alias (an empty alias), not
    /// an error.
    fn node_alias(&mut self, node: u64) -> Result<String, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_TABLE_SCAN, MID_TABLE_SCAN_ALIAS, node)?;
        check_error(&resp)?;
        Ok(pb::read_string_at_field(&resp, 1)?.unwrap_or_default())
    }

    /// Reads the base-table column indexes a `ResolvedTableScan` reads.
    ///
    /// `column_index_list()` is a repeated int32, one ordinal per scanned column
    /// aligned with `column_list()`. An empty scan yields an empty vector.
    fn node_column_index_list(&mut self, node: u64) -> Result<Vec<i32>, Error> {
        let resp = self.invoke_handle(
            SVC_RESOLVED_TABLE_SCAN,
            MID_TABLE_SCAN_COLUMN_INDEX_LIST,
            node,
        )?;
        check_error(&resp)?;
        Ok(pb::read_int32s_at_field(&resp, 1)?)
    }

    /// Reads whether an aggregate function call applies DISTINCT.
    ///
    /// `distinct()` is a bool on `ResolvedNonScalarFunctionCallBase`. proto3
    /// omits a false value, so a missing field means the call is not DISTINCT.
    fn node_distinct(&mut self, node: u64) -> Result<bool, Error> {
        self.rpc_bool(
            SVC_RESOLVED_NON_SCALAR_FUNCTION_CALL_BASE,
            MID_DISTINCT,
            node,
        )
    }

    /// Reads the source byte range a resolved node spans, if one was recorded.
    ///
    /// `GetParseLocationRangeOrNULL` yields a `ParseLocationRange` (or a null
    /// handle for nodes with no recorded location); its `Start`/`End` are
    /// `ParseLocationPoint`s that [`Module::byte_range_from_points`] turns into a
    /// validated byte range, shared with the parser AST's location logic.
    fn node_parse_location(&mut self, node: u64) -> Result<Option<Range<usize>>, Error> {
        let range = self.rpc_handle(SVC_RESOLVED_NODE, MID_PARSE_LOCATION_RANGE, node)?;
        if range == 0 {
            return Ok(None);
        }
        let start_point = self.rpc_handle(SVC_PARSE_LOCATION_RANGE, MID_RANGE_START, range)?;
        let end_point = self.rpc_handle(SVC_PARSE_LOCATION_RANGE, MID_RANGE_END, range)?;
        self.byte_range_from_points(start_point, end_point)
    }

    /// Reads the kind of a `ResolvedJoinScan`.
    ///
    /// `join_type()` is a `ResolvedJoinScanEnums::JoinType`. The value always
    /// names a concrete join kind (the enum reserves no zero default), so an
    /// unrecognized or missing value is surfaced as an error rather than being
    /// silently mapped to a default.
    fn node_join_type(&mut self, node: u64) -> Result<JoinType, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_JOIN_SCAN, MID_JOIN_TYPE, node)?;
        check_error(&resp)?;
        match pb::read_int32_at_field(&resp, 1)? {
            Some(JOIN_TYPE_INNER) => Ok(JoinType::Inner),
            Some(JOIN_TYPE_LEFT) => Ok(JoinType::Left),
            Some(JOIN_TYPE_RIGHT) => Ok(JoinType::Right),
            Some(JOIN_TYPE_FULL) => Ok(JoinType::Full),
            other => Err(Error::Protocol(format!("unknown join type: {other:?}"))),
        }
    }

    /// Reads whether a `ResolvedJoinScan` was written with a `USING` clause.
    ///
    /// `has_using()` is a bool on the join scan. proto3 omits a false value, so a
    /// missing field means the join uses no `USING` clause.
    fn node_has_using(&mut self, node: u64) -> Result<bool, Error> {
        self.rpc_bool(SVC_RESOLVED_JOIN_SCAN, MID_JOIN_SCAN_HAS_USING, node)
    }

    /// Reads whether a `ResolvedOrderByItem` sorts descending.
    ///
    /// `is_descending()` is a bool; proto3 omits a false value, so a missing
    /// field means the item sorts ascending (the default).
    fn node_is_descending(&mut self, node: u64) -> Result<bool, Error> {
        self.rpc_bool(SVC_RESOLVED_ORDER_BY_ITEM, MID_IS_DESCENDING, node)
    }

    /// Reads whether a `ResolvedColumnRef` is a correlated reference.
    ///
    /// `is_correlated()` is a bool; proto3 omits a false value, so a missing
    /// field means the reference reads a column of its own query.
    fn node_is_correlated(&mut self, node: u64) -> Result<bool, Error> {
        self.rpc_bool(SVC_RESOLVED_COLUMN_REF, MID_COLUMN_REF_IS_CORRELATED, node)
    }

    /// Reads the set operator of a `ResolvedSetOperationScan`.
    ///
    /// `op_type()` is a `ResolvedSetOperationScanEnums::SetOperationType`. As
    /// with a join kind, the value always names a concrete operator (no zero
    /// default), so an unrecognized or missing value is surfaced as an error.
    fn node_set_operation(&mut self, node: u64) -> Result<SetOperation, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_SET_OPERATION_SCAN, MID_OP_TYPE, node)?;
        check_error(&resp)?;
        match pb::read_int32_at_field(&resp, 1)? {
            Some(OP_TYPE_UNION_ALL) => Ok(SetOperation::UnionAll),
            Some(OP_TYPE_UNION_DISTINCT) => Ok(SetOperation::UnionDistinct),
            Some(OP_TYPE_INTERSECT_ALL) => Ok(SetOperation::IntersectAll),
            Some(OP_TYPE_INTERSECT_DISTINCT) => Ok(SetOperation::IntersectDistinct),
            Some(OP_TYPE_EXCEPT_ALL) => Ok(SetOperation::ExceptAll),
            Some(OP_TYPE_EXCEPT_DISTINCT) => Ok(SetOperation::ExceptDistinct),
            other => Err(Error::Protocol(format!("unknown set operation: {other:?}"))),
        }
    }

    /// Reads the declared type of a `ResolvedColumnDefinition`, rendered as a
    /// type name (e.g. `INT64`, `STRING`) via `Type::DebugString`.
    fn node_column_definition_type(&mut self, node: u64) -> Result<String, Error> {
        let type_handle = self.rpc_handle(
            SVC_RESOLVED_COLUMN_DEFINITION,
            MID_COLUMN_DEFINITION_TYPE,
            node,
        )?;
        self.type_debug_string(type_handle)
    }

    /// Reads the target column names of a `ResolvedInsertStmt` (the columns the
    /// statement writes into), mirroring [`node_scan_columns`](Self::node_scan_columns).
    fn node_insert_columns(&mut self, node: u64) -> Result<Vec<String>, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_INSERT_STMT, MID_INSERT_COLUMN_LIST, node)?;
        check_error(&resp)?;
        pb::read_handles_at_field(&resp, 1)?
            .into_iter()
            .map(|column| self.rpc_string(SVC_RESOLVED_COLUMN, MID_COLUMN_NAME, column))
            .collect()
    }

    /// Reads the conflict-handling mode of a `ResolvedInsertStmt`.
    ///
    /// `insert_mode()` is a `ResolvedInsertStmtEnums::InsertMode`. An
    /// unrecognized or missing value is surfaced as an error rather than mapped
    /// to a default.
    fn node_insert_mode(&mut self, node: u64) -> Result<InsertMode, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_INSERT_STMT, MID_INSERT_MODE, node)?;
        check_error(&resp)?;
        match pb::read_int32_at_field(&resp, 1)? {
            Some(INSERT_MODE_OR_ERROR) => Ok(InsertMode::Error),
            Some(INSERT_MODE_OR_IGNORE) => Ok(InsertMode::Ignore),
            Some(INSERT_MODE_OR_REPLACE) => Ok(InsertMode::Replace),
            Some(INSERT_MODE_OR_UPDATE) => Ok(InsertMode::Update),
            other => Err(Error::Protocol(format!("unknown insert mode: {other:?}"))),
        }
    }

    /// Reads the existence-handling mode of a CREATE statement via the base
    /// `ResolvedCreateStatement` service, invoked with the concrete statement's
    /// handle. An unrecognized or missing value is surfaced as an error rather
    /// than mapped to a default.
    fn node_create_mode(&mut self, node: u64) -> Result<CreateMode, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_CREATE_STATEMENT, MID_CREATE_MODE, node)?;
        check_error(&resp)?;
        match pb::read_int32_at_field(&resp, 1)? {
            Some(CREATE_MODE_DEFAULT) => Ok(CreateMode::Default),
            Some(CREATE_MODE_OR_REPLACE) => Ok(CreateMode::OrReplace),
            Some(CREATE_MODE_IF_NOT_EXISTS) => Ok(CreateMode::IfNotExists),
            other => Err(Error::Protocol(format!("unknown create mode: {other:?}"))),
        }
    }

    /// Reads the action a `ResolvedMergeWhen` performs.
    ///
    /// `action_type()` is a `ResolvedMergeWhenEnums::ActionType`. An
    /// unrecognized or missing value is surfaced as an error rather than mapped
    /// to a default.
    fn node_merge_action(&mut self, node: u64) -> Result<MergeAction, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_MERGE_WHEN, MID_MERGE_ACTION_TYPE, node)?;
        check_error(&resp)?;
        match pb::read_int32_at_field(&resp, 1)? {
            Some(MERGE_ACTION_INSERT) => Ok(MergeAction::Insert),
            Some(MERGE_ACTION_UPDATE) => Ok(MergeAction::Update),
            Some(MERGE_ACTION_DELETE) => Ok(MergeAction::Delete),
            other => Err(Error::Protocol(format!("unknown merge action: {other:?}"))),
        }
    }

    /// Reads which rows a `ResolvedMergeWhen` applies to.
    ///
    /// `match_type()` is a `ResolvedMergeWhenEnums::MatchType`. An unrecognized
    /// or missing value is surfaced as an error rather than mapped to a default.
    fn node_merge_match(&mut self, node: u64) -> Result<MergeMatch, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_MERGE_WHEN, MID_MERGE_MATCH_TYPE, node)?;
        check_error(&resp)?;
        match pb::read_int32_at_field(&resp, 1)? {
            Some(MERGE_MATCH_MATCHED) => Ok(MergeMatch::Matched),
            Some(MERGE_MATCH_NOT_MATCHED_BY_SOURCE) => Ok(MergeMatch::NotMatchedBySource),
            Some(MERGE_MATCH_NOT_MATCHED_BY_TARGET) => Ok(MergeMatch::NotMatchedByTarget),
            other => Err(Error::Protocol(format!("unknown merge match: {other:?}"))),
        }
    }

    /// Reads the kind of a `ResolvedSubqueryExpr`.
    ///
    /// `subquery_type()` is a `ResolvedSubqueryExprEnums::SubqueryType`. Only the
    /// forms this wasm build can produce are mapped; a `LIKE ANY/ALL` value (or
    /// any other unrecognized or missing one) is surfaced as an error rather
    /// than being silently mapped to a default.
    fn node_subquery_kind(&mut self, node: u64) -> Result<SubqueryKind, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_SUBQUERY_EXPR, MID_SUBQUERY_TYPE, node)?;
        check_error(&resp)?;
        match pb::read_int32_at_field(&resp, 1)? {
            Some(SUBQUERY_TYPE_SCALAR) => Ok(SubqueryKind::Scalar),
            Some(SUBQUERY_TYPE_ARRAY) => Ok(SubqueryKind::Array),
            Some(SUBQUERY_TYPE_EXISTS) => Ok(SubqueryKind::Exists),
            Some(SUBQUERY_TYPE_IN) => Ok(SubqueryKind::In),
            other => Err(Error::Protocol(format!("unknown subquery kind: {other:?}"))),
        }
    }

    /// Reads the names of a `ResolvedAggregateScan`'s `GROUP BY` columns.
    ///
    /// `group_by_list()` yields the `ResolvedComputedColumn`s that define the
    /// grouping keys; each one's `column()` is the `ResolvedColumn` naming it.
    fn node_group_by_columns(&mut self, node: u64) -> Result<Vec<String>, Error> {
        self.node_computed_column_names(node, MID_GROUP_BY_LIST)
    }

    /// Reads the names of a `ResolvedAggregateScan`'s aggregate output columns.
    ///
    /// `aggregate_list()` yields the `ResolvedComputedColumn`s that define the
    /// aggregate results (one per aggregate in the `SELECT`/`HAVING`); each
    /// one's `column()` is the `ResolvedColumn` naming it (a synthetic name such
    /// as `$agg1`).
    fn node_aggregate_columns(&mut self, node: u64) -> Result<Vec<String>, Error> {
        self.node_computed_column_names(node, MID_AGGREGATE_LIST)
    }

    /// Reads the column names from a `ResolvedAggregateScanBase` computed-column
    /// list (its `GroupByList` or `AggregateList`), selected by `mid`.
    ///
    /// Each entry is a `ResolvedComputedColumn` whose `column()` is the
    /// `ResolvedColumn` naming it.
    fn node_computed_column_names(&mut self, node: u64, mid: i32) -> Result<Vec<String>, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_AGGREGATE_SCAN_BASE, mid, node)?;
        check_error(&resp)?;
        pb::read_handles_at_field(&resp, 1)?
            .into_iter()
            .map(|computed| self.node_computed_column_name(computed))
            .collect()
    }

    /// Reads the name of the column a single `ResolvedComputedColumn` defines.
    ///
    /// `column()` yields the `ResolvedColumn` naming the computed result; its
    /// `Name` is that column's name (the `n` in `id + 1 AS n`).
    fn node_computed_column_name(&mut self, computed: u64) -> Result<String, Error> {
        let column = self.rpc_handle(
            SVC_RESOLVED_COMPUTED_COLUMN,
            MID_COMPUTED_COLUMN_COLUMN,
            computed,
        )?;
        self.rpc_string(SVC_RESOLVED_COLUMN, MID_COLUMN_NAME, column)
    }

    /// Reads the `LIMIT`/`OFFSET` row counts of a `ResolvedLimitOffsetScan`.
    ///
    /// `limit()`/`offset()` are expressions (a null handle for an absent
    /// clause); each contributes a value only when it is an `INT64` literal.
    fn node_limit_offset(&mut self, node: u64) -> Result<LimitOffset, Error> {
        let limit_expr = self.rpc_handle(SVC_RESOLVED_LIMIT_OFFSET_SCAN, MID_LIMIT, node)?;
        let offset_expr = self.rpc_handle(SVC_RESOLVED_LIMIT_OFFSET_SCAN, MID_OFFSET, node)?;
        Ok(LimitOffset {
            limit: self.literal_int64_value(limit_expr)?,
            offset: self.literal_int64_value(offset_expr)?,
        })
    }

    /// Reads an expression's value as an `i64` when it is an `INT64` literal.
    ///
    /// Returns `None` for a null handle (an absent clause) or any expression
    /// that is not an integer literal (e.g. a query parameter), reusing the
    /// literal machinery so the type dispatch stays in one place.
    fn literal_int64_value(&mut self, expr: u64) -> Result<Option<i64>, Error> {
        if expr == 0 || self.node_kind(expr)? != KIND_LITERAL {
            return Ok(None);
        }
        match self.node_literal_value(expr)? {
            Some(LiteralValue::Int64(value)) => Ok(Some(value)),
            _ => Ok(None),
        }
    }

    /// Reads the catalog name of the function a `ResolvedFunctionCall` invokes.
    ///
    /// `function()` yields the `zetasql::Function`, whose `Name` is the catalog
    /// name (e.g. `$add` for `+`, `lower` for `LOWER()`).
    fn node_function_name(&mut self, node: u64) -> Result<String, Error> {
        let function = self.rpc_handle(SVC_RESOLVED_FUNCTION_CALL_BASE, MID_FUNCTION, node)?;
        self.rpc_string(SVC_FUNCTION, MID_FUNCTION_NAME, function)
    }

    /// Reads the error mode of a function call.
    ///
    /// The enum reserves no zero default, so an unrecognized or missing value is
    /// an error rather than being silently mapped to a default.
    fn node_error_mode(&mut self, node: u64) -> Result<ErrorMode, Error> {
        match self.rpc_int32(SVC_RESOLVED_FUNCTION_CALL_BASE, MID_ERROR_MODE, node)? {
            ERROR_MODE_DEFAULT => Ok(ErrorMode::Default),
            ERROR_MODE_SAFE => Ok(ErrorMode::Safe),
            other => Err(Error::Protocol(format!("unknown error mode: {other}"))),
        }
    }

    /// Reads the number of value arguments a `ResolvedFunctionCall` takes.
    ///
    /// `argument_list_size()` counts only the value arguments, excluding any
    /// aggregate modifiers. proto3 omits a zero count, so a missing field means
    /// a zero-argument call (e.g. `CURRENT_TIMESTAMP()`); a negative count is
    /// invalid and surfaces as an error rather than being silently clamped.
    fn node_argument_count(&mut self, node: u64) -> Result<usize, Error> {
        let resp = self.invoke_handle(
            SVC_RESOLVED_FUNCTION_CALL_BASE,
            MID_ARGUMENT_LIST_SIZE,
            node,
        )?;
        check_error(&resp)?;
        let count = pb::read_int32_at_field(&resp, 1)?.unwrap_or(0);
        usize::try_from(count).map_err(|e| Error::Protocol(e.to_string()))
    }

    /// Reads whether a `ResolvedQueryStmt` produces a value table.
    ///
    /// `is_value_table()` is a bool on the statement. proto3 omits a false value,
    /// so a missing field means the query produces ordinary named-column rows.
    fn node_is_value_table(&mut self, node: u64) -> Result<bool, Error> {
        self.rpc_bool(SVC_RESOLVED_QUERY_STMT, MID_QUERY_STMT_IS_VALUE_TABLE, node)
    }

    /// Reads whether a `ResolvedLiteral`'s type was stated explicitly.
    ///
    /// `has_explicit_type()` is a bool on the literal. proto3 omits a false
    /// value, so a missing field means the type was inferred, not stated.
    fn node_has_explicit_type(&mut self, node: u64) -> Result<bool, Error> {
        self.rpc_bool(SVC_RESOLVED_LITERAL, MID_LITERAL_HAS_EXPLICIT_TYPE, node)
    }

    /// Reads the constant a `ResolvedLiteral` node carries.
    ///
    /// Types this crate does not model yield `None` rather than an error.
    fn node_literal_value(&mut self, node: u64) -> Result<Option<LiteralValue>, Error> {
        let value = self.rpc_handle(SVC_RESOLVED_LITERAL, MID_LITERAL_VALUE, node)?;
        self.read_value(value)
    }

    /// Reads a `Value` handle into a [`LiteralValue`].
    ///
    /// The value's type is taken from the value itself and rendered in the fixed
    /// internal mode, so dispatch is independent of the module's display product
    /// mode. Scalars dispatch on that name; composites, whose element types are
    /// not known statically, route on the value's `TypeKind` and recurse into
    /// their element values. Types this crate does not model yield `None`; a
    /// composite yields `None` if any element does.
    fn read_value(&mut self, value: u64) -> Result<Option<LiteralValue>, Error> {
        // A NULL value has no readable contents; the typed accessors below trap
        // on the wasm side if called on one, so detect NULL before dispatching.
        if self.value_is_null(value)? {
            return Ok(Some(LiteralValue::Null));
        }
        let type_handle = self.rpc_handle(SVC_VALUE, MID_VALUE_TYPE, value)?;
        let type_name = self.dispatch_type_name(type_handle)?;
        let scalar = match type_name.as_str() {
            TYPE_INT64 => LiteralValue::Int64(self.value_int64(value, MID_VALUE_INT64)?),
            TYPE_INT32 => LiteralValue::Int32(self.value_int32(value, MID_VALUE_INT32)?),
            TYPE_UINT32 => LiteralValue::Uint32(self.value_uint32(value, MID_VALUE_UINT32)?),
            TYPE_UINT64 => LiteralValue::Uint64(self.value_uint64(value, MID_VALUE_UINT64)?),
            TYPE_FLOAT => LiteralValue::Float(self.value_float(value, MID_VALUE_FLOAT)?),
            TYPE_BOOL => LiteralValue::Bool(self.value_bool(value, MID_VALUE_BOOL)?),
            TYPE_STRING => {
                LiteralValue::String(self.rpc_string(SVC_VALUE, MID_VALUE_STRING, value)?)
            }
            TYPE_DOUBLE => LiteralValue::Double(self.value_double(value, MID_VALUE_DOUBLE)?),
            TYPE_BYTES => LiteralValue::Bytes(self.value_bytes(value, MID_VALUE_BYTES)?),
            TYPE_DATE => LiteralValue::Date(self.value_int32(value, MID_VALUE_DATE)?),
            TYPE_TIMESTAMP => {
                LiteralValue::Timestamp(self.value_int64(value, MID_VALUE_TIMESTAMP_MICROS)?)
            }
            TYPE_NUMERIC => LiteralValue::Numeric(self.value_child_string(
                value,
                MID_VALUE_NUMERIC,
                SVC_NUMERIC_VALUE,
                MID_NUMERIC_APPEND_TO_STRING,
            )?),
            TYPE_DATETIME => LiteralValue::Datetime(self.value_child_string(
                value,
                MID_VALUE_DATETIME,
                SVC_DATETIME_VALUE,
                MID_DATETIME_DEBUG_STRING,
            )?),
            TYPE_TIME => LiteralValue::Time(self.value_child_string(
                value,
                MID_VALUE_TIME,
                SVC_TIME_VALUE,
                MID_TIME_DEBUG_STRING,
            )?),
            TYPE_INTERVAL => LiteralValue::Interval(self.value_child_string(
                value,
                MID_VALUE_INTERVAL,
                SVC_INTERVAL_VALUE,
                MID_INTERVAL_APPEND_TO_STRING,
            )?),
            // Not a modelled scalar; fall through to the composite router.
            _ => return self.read_composite_value(value),
        };
        Ok(Some(scalar))
    }

    /// Routes a non-scalar `Value` on its `TypeKind` and recurses into elements.
    /// A kind this crate does not model yields `None`.
    fn read_composite_value(&mut self, value: u64) -> Result<Option<LiteralValue>, Error> {
        match self.value_int32(value, MID_VALUE_TYPE_KIND)? {
            TYPE_KIND_ARRAY => self.read_array_value(value),
            TYPE_KIND_STRUCT => self.read_struct_value(value),
            TYPE_KIND_RANGE => self.read_range_value(value),
            TYPE_KIND_JSON => {
                let resp = self.value_resp(value, MID_VALUE_JSON_STRING)?;
                Ok(Some(LiteralValue::Json(
                    pb::read_string_at_field(&resp, 1)?.unwrap_or_default(),
                )))
            }
            _ => Ok(None),
        }
    }

    /// Reads an `ARRAY` value as its element values in order. Yields `None` if
    /// any element is of a type this crate does not model.
    fn read_array_value(&mut self, value: u64) -> Result<Option<LiteralValue>, Error> {
        let count = self.value_int32(value, MID_VALUE_NUM_ELEMENTS)?;
        let mut elements = Vec::new();
        for index in 0..count {
            let element = self.value_indexed_child(value, MID_VALUE_ELEMENT, index)?;
            let Some(literal) = self.read_value(element)? else {
                return Ok(None);
            };
            elements.push(literal);
        }
        Ok(Some(LiteralValue::Array(elements)))
    }

    /// Reads a `STRUCT` value as `(name, value)` pairs in order. Field names come
    /// from the struct's type (anonymous fields report an empty name). Yields
    /// `None` if any field is of a type this crate does not model.
    fn read_struct_value(&mut self, value: u64) -> Result<Option<LiteralValue>, Error> {
        let count = self.value_int32(value, MID_VALUE_NUM_FIELDS)?;
        let struct_type = self.rpc_handle(SVC_VALUE, MID_VALUE_TYPE, value)?;
        let mut fields = Vec::new();
        for index in 0..count {
            let name = self.struct_field_name(struct_type, index)?;
            let field = self.value_indexed_child(value, MID_VALUE_FIELD, index)?;
            let Some(literal) = self.read_value(field)? else {
                return Ok(None);
            };
            fields.push((name, literal));
        }
        Ok(Some(LiteralValue::Struct(fields)))
    }

    /// Reads a `RANGE` value as its `[start, end)` bounds, each an unbounded
    /// bound reading back as [`LiteralValue::Null`].
    fn read_range_value(&mut self, value: u64) -> Result<Option<LiteralValue>, Error> {
        let start_value = self.rpc_handle(SVC_VALUE, MID_VALUE_RANGE_START, value)?;
        let end_value = self.rpc_handle(SVC_VALUE, MID_VALUE_RANGE_END, value)?;
        let (Some(start), Some(end)) = (self.read_value(start_value)?, self.read_value(end_value)?)
        else {
            return Ok(None);
        };
        Ok(Some(LiteralValue::Range {
            start: Box::new(start),
            end: Box::new(end),
        }))
    }

    /// Fetches the i-th child of a composite `Value` (an array element or struct
    /// field), returned as a borrowed handle into the parent value.
    fn value_indexed_child(&mut self, value: u64, mid: i32, index: i32) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, value);
        pb::append_int32(&mut req, 2, index);
        let resp = self.invoke(SVC_VALUE, mid, &req)?;
        check_error(&resp)?;
        Ok(pb::read_handle_at_field(&resp, 1)?)
    }

    /// Reads the name of a struct type's i-th field. The accessor returns a
    /// submessage carrying the name at field 1; an anonymous field reads back as
    /// an empty name.
    fn struct_field_name(&mut self, struct_type: u64, index: i32) -> Result<String, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, struct_type);
        pb::append_int32(&mut req, 2, index);
        let resp = self.invoke(SVC_STRUCT_TYPE, MID_STRUCT_TYPE_FIELD, &req)?;
        check_error(&resp)?;
        let field = pb::read_bytes_at_field(&resp, 1)?.unwrap_or_default();
        Ok(pb::read_string_at_field(&field, 1)?.unwrap_or_default())
    }

    /// Reads an int64 from a `Value` handle via the given accessor.
    ///
    /// Invokes a `Value` accessor (method `mid` on `SVC_VALUE`) and returns the
    /// error-checked response bytes. Every `value_*` reader shares this
    /// call/`check_error` prologue and differs only in how it decodes field 1.
    fn value_resp(&mut self, value: u64, mid: i32) -> Result<Vec<u8>, Error> {
        let resp = self.invoke_handle(SVC_VALUE, mid, value)?;
        check_error(&resp)?;
        Ok(resp)
    }

    /// A proto3 scalar equal to its zero default is omitted from the response,
    /// so an absent field decodes as `0` rather than an error — a `Value` is
    /// only read after its non-null type is confirmed, so absence here always
    /// means the value is zero (e.g. `SELECT 0`, or the epoch timestamp).
    fn value_int64(&mut self, value: u64, mid: i32) -> Result<i64, Error> {
        let resp = self.value_resp(value, mid)?;
        Ok(pb::read_int64_at_field(&resp, 1)?.unwrap_or(0))
    }

    /// Reads a bool from a `Value` handle via the given accessor.
    fn value_bool(&mut self, value: u64, mid: i32) -> Result<bool, Error> {
        let resp = self.value_resp(value, mid)?;
        Ok(pb::read_bool_at_field(&resp, 1)?)
    }

    /// Reads whether a `Value` handle holds `NULL`.
    ///
    /// `is_null()` is a bool; proto3 omits a false value, so a missing field
    /// means the value is non-null.
    fn value_is_null(&mut self, value: u64) -> Result<bool, Error> {
        self.value_bool(value, MID_VALUE_IS_NULL)
    }

    /// Reads a double from a `Value` handle via the given accessor. An absent
    /// field decodes as `0.0` for the same proto3 reason as [`value_int64`].
    fn value_double(&mut self, value: u64, mid: i32) -> Result<f64, Error> {
        let resp = self.value_resp(value, mid)?;
        Ok(pb::read_double_at_field(&resp, 1)?.unwrap_or(0.0))
    }

    /// Reads the raw bytes of a `BYTES` `Value` handle via the given accessor.
    /// An absent field decodes as empty for the same proto3 reason as
    /// [`value_int64`] — an empty `BYTES` literal (`b''`) is omitted on the wire.
    fn value_bytes(&mut self, value: u64, mid: i32) -> Result<Vec<u8>, Error> {
        let resp = self.value_resp(value, mid)?;
        Ok(pb::read_bytes_at_field(&resp, 1)?.unwrap_or_default())
    }

    /// Reads an int32 from a `Value` handle via the given accessor. An absent
    /// field decodes as `0` for the same proto3 reason as [`value_int64`].
    fn value_int32(&mut self, value: u64, mid: i32) -> Result<i32, Error> {
        let resp = self.value_resp(value, mid)?;
        Ok(pb::read_int32_at_field(&resp, 1)?.unwrap_or(0))
    }

    /// Reads a uint32 from a `Value` handle via the given accessor. An absent
    /// field decodes as `0` for the same proto3 reason as [`value_int64`].
    fn value_uint32(&mut self, value: u64, mid: i32) -> Result<u32, Error> {
        let resp = self.value_resp(value, mid)?;
        Ok(pb::read_uint32_at_field(&resp, 1)?.unwrap_or(0))
    }

    /// Reads a uint64 from a `Value` handle via the given accessor. An absent
    /// field decodes as `0` for the same proto3 reason as [`value_int64`].
    fn value_uint64(&mut self, value: u64, mid: i32) -> Result<u64, Error> {
        let resp = self.value_resp(value, mid)?;
        Ok(pb::read_uint64_at_field(&resp, 1)?.unwrap_or(0))
    }

    /// Reads a float from a `Value` handle via the given accessor. An absent
    /// field decodes as `0.0` for the same proto3 reason as [`value_int64`].
    fn value_float(&mut self, value: u64, mid: i32) -> Result<f32, Error> {
        let resp = self.value_resp(value, mid)?;
        Ok(pb::read_float_at_field(&resp, 1)?.unwrap_or(0.0))
    }

    /// Reads a complex scalar's canonical text form.
    ///
    /// A `NUMERIC`/`DATETIME`/`TIME`/`INTERVAL` value has no primitive
    /// representation: its accessor (`value_mid`) hands back a child object
    /// handle, whose own string accessor (`str_svc`/`str_mid`) prints the
    /// canonical text. An absent string decodes as empty for the same proto3
    /// reason as [`value_int64`] — a zero-length canonical form is never emitted
    /// in practice, but this keeps the reader total.
    fn value_child_string(
        &mut self,
        value: u64,
        value_mid: i32,
        str_svc: i32,
        str_mid: i32,
    ) -> Result<String, Error> {
        let child = self.rpc_handle(SVC_VALUE, value_mid, value)?;
        let resp = self.invoke_handle(str_svc, str_mid, child)?;
        check_error(&resp)?;
        Ok(pb::read_string_at_field(&resp, 1)?.unwrap_or_default())
    }

    /// Reads the `ResolvedColumn` a `ResolvedColumnRef` node points at.
    fn node_column_ref(&mut self, node: u64) -> Result<ColumnReference, Error> {
        self.node_column_via(node, SVC_RESOLVED_COLUMN_REF, MID_COLUMN_REF_COLUMN)
    }

    /// Reads the `ResolvedColumn` returned by a node's column accessor.
    fn node_column_via(
        &mut self,
        node: u64,
        service: i32,
        method: i32,
    ) -> Result<ColumnReference, Error> {
        let column = self.rpc_handle(service, method, node)?;
        self.resolved_column(column)
    }

    /// Reads the table, name and id of a `ResolvedColumn`.
    fn resolved_column(&mut self, column: u64) -> Result<ColumnReference, Error> {
        let table = self.rpc_string(SVC_RESOLVED_COLUMN, MID_COLUMN_TABLE_NAME, column)?;
        let name = self.rpc_string(SVC_RESOLVED_COLUMN, MID_COLUMN_NAME, column)?;
        // column_id is always positive; the proto3 zero default never occurs.
        let id = self.rpc_int32(SVC_RESOLVED_COLUMN, MID_COLUMN_ID, column)?;
        Ok(ColumnReference { table, name, id })
    }

    /// Returns a node's resolved type name, or `None` if it is not an expression.
    ///
    /// Only `ResolvedExpr` subclasses carry a type; asking a scan or statement
    /// for one would be meaningless, so `IsExpression` gates the lookup.
    fn node_type_name(&mut self, node: u64) -> Result<Option<String>, Error> {
        let is_expr = self.invoke_handle(SVC_RESOLVED_NODE, MID_IS_EXPRESSION, node)?;
        check_error(&is_expr)?;
        if !pb::read_bool_at_field(&is_expr, 1)? {
            return Ok(None);
        }

        let type_handle = self.rpc_handle(SVC_RESOLVED_EXPR, MID_EXPR_TYPE, node)?;
        if type_handle == 0 {
            return Ok(None);
        }
        self.type_debug_string(type_handle).map(Some)
    }

    /// Records `node` if it is a table scan, then recurses into its children.
    fn collect_table_scans(&mut self, node: u64, tables: &mut Vec<TableRef>) -> Result<(), Error> {
        if self.node_kind(node)? == KIND_TABLE_SCAN {
            self.record_table_scan(node, tables)?;
        }
        for child in self.child_nodes(node)? {
            if child != 0 {
                self.collect_table_scans(child, tables)?;
            }
        }
        Ok(())
    }

    /// Adds the table and columns read by one `ResolvedTableScan` to `tables`.
    fn record_table_scan(&mut self, scan: u64, tables: &mut Vec<TableRef>) -> Result<(), Error> {
        for column in self.scan_column_handles(scan)? {
            let table_name = self.rpc_string(SVC_RESOLVED_COLUMN, MID_COLUMN_TABLE_NAME, column)?;
            let column_name = self.rpc_string(SVC_RESOLVED_COLUMN, MID_COLUMN_NAME, column)?;
            add_referenced_column(tables, &table_name, column_name);
        }
        Ok(())
    }

    /// Returns the child node handles of a resolved node via `GetChildNodes`.
    fn child_nodes(&mut self, node: u64) -> Result<Vec<u64>, Error> {
        let resp = self.invoke_handle(SVC_RESOLVED_NODE, MID_GET_CHILD_NODES, node)?;
        check_error(&resp)?;
        Ok(pb::read_handles_at_field(&resp, 1)?)
    }

    /// Returns a type handle's SQL name in the module's configured product mode
    /// (e.g. `DOUBLE` in internal mode, `FLOAT64` in external/BigQuery mode). Used
    /// wherever a type name is surfaced to the caller.
    fn type_debug_string(&mut self, type_handle: u64) -> Result<String, Error> {
        let mode = self.product_mode();
        self.render_type_name(type_handle, mode)
    }

    /// Returns a type handle's SQL name in the fixed internal product mode,
    /// independent of the module's display mode. Literal-value dispatch matches on
    /// this so a value's type resolves to the same scalar spelling
    /// (e.g. `DOUBLE`, `FLOAT`) whether the module renders types internally or
    /// externally.
    fn dispatch_type_name(&mut self, type_handle: u64) -> Result<String, Error> {
        self.render_type_name(type_handle, PRODUCT_MODE_INTERNAL)
    }

    /// Renders a type handle's SQL name via `Type::TypeName(mode)`.
    fn render_type_name(&mut self, type_handle: u64, mode: i32) -> Result<String, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, type_handle);
        pb::append_int32(&mut req, 2, mode);
        let resp = self.invoke(SVC_TYPE, MID_TYPE_NAME, &req)?;
        check_error(&resp)?;
        pb::read_string_at_field(&resp, 1)?
            .ok_or_else(|| Error::Protocol("type name not found".into()))
    }

    /// Common helper: passes a single handle and returns the string from field 1.
    /// An absent field decodes as `""` (proto3 omits an empty string, e.g. for
    /// `SELECT ''` or a `DefaultValue::String("")` argument).
    fn rpc_string(&mut self, svc: i32, mid: i32, ptr: u64) -> Result<String, Error> {
        let resp = self.invoke_handle(svc, mid, ptr)?;
        check_error(&resp)?;
        Ok(pb::read_string_at_field(&resp, 1)?.unwrap_or_default())
    }

    /// Common helper: passes a single handle and returns the int32 from field 1.
    /// An absent field decodes as `0` (proto3 omits a zero default).
    fn rpc_int32(&mut self, svc: i32, mid: i32, ptr: u64) -> Result<i32, Error> {
        let resp = self.invoke_handle(svc, mid, ptr)?;
        check_error(&resp)?;
        Ok(pb::read_int32_at_field(&resp, 1)?.unwrap_or(0))
    }

    /// Common helper: passes a single handle and returns the bool from field 1.
    /// An absent field decodes as `false` (proto3 omits a false default).
    fn rpc_bool(&mut self, svc: i32, mid: i32, ptr: u64) -> Result<bool, Error> {
        let resp = self.invoke_handle(svc, mid, ptr)?;
        check_error(&resp)?;
        Ok(pb::read_bool_at_field(&resp, 1)?)
    }
}

/// Records `column` under `table_name`, grouping repeated tables and skipping a
/// column already recorded for that table (so lineage stays deduplicated).
/// Whether a resolved node of this kind is a `ResolvedCreateStatement` and so
/// carries a `CreateMode`.
///
/// `CreateMode` lives on the base `ResolvedCreateStatement`, which every CREATE
/// form derives from, and is read through the base service via an upcast (see
/// `node_create_mode`). This lists the concrete CREATE kinds this wasm build can
/// produce that we have verified respond to that accessor; the authoritative set
/// of `ResolvedCreateStatement` subclasses is the
/// `AnyResolvedCreateStatementProto` oneof. `ResolvedCreateRowAccessPolicyStmt`
/// is deliberately excluded, as it is not a `ResolvedCreateStatement` and handles
/// its mode separately.
fn is_create_statement(kind: &str) -> bool {
    matches!(
        kind,
        KIND_CREATE_TABLE_STMT
            | KIND_CREATE_TABLE_AS_SELECT_STMT
            | KIND_CREATE_VIEW_STMT
            | KIND_CREATE_MATERIALIZED_VIEW_STMT
            | KIND_CREATE_EXTERNAL_TABLE_STMT
            | KIND_CREATE_FUNCTION_STMT
    )
}

fn add_referenced_column(tables: &mut Vec<TableRef>, table_name: &str, column: String) {
    if let Some(existing) = tables.iter_mut().find(|table| table.name == table_name) {
        if !existing.columns.contains(&column) {
            existing.columns.push(column);
        }
    } else {
        tables.push(TableRef {
            name: table_name.to_owned(),
            columns: vec![column],
        });
    }
}
