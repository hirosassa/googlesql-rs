//! High-level API for the `GoogleSQL` analyzer.
//!
//! Call chain (svc/mid values measured from the wazero reference glue):
//! NewAnalyzerOptions2(554,1) + NewTypeFactory(1420,0) + NewSimpleCatalog(1348,0)
//! → AnalyzeStatement(0,2). All acquired handles are released after use.
//!
//! [`Module::analyze_statement`] resolves against an empty catalog;
//! [`Module::analyze_statement_with_catalog`] registers user-defined tables
//! (via `SimpleTable`/`SimpleColumn`) first. Both report success or failure only.
//! [`Module::analyze_output_columns`] returns the query's resolved output schema,
//! and [`Module::referenced_tables`] returns the tables and columns it reads.
//!
//! All of these share one pipeline: they build the analyzer handles, run the
//! analysis, and let a caller-supplied closure read the `AnalyzerOutput` before
//! the handles are torn down (see [`Module::run_analysis`]).

use std::collections::HashMap;

use crate::builtin_function_names::is_builtin_function_name;
use crate::decimal;
use crate::error::{Error, check_error};
use crate::pb;
use crate::resolved::{OutputColumn, ResolvedNode, TableRef};
use crate::runtime::{Handle, Module};

const SVC_ANALYZER: i32 = 0;
const MID_ANALYZE_EXPRESSION: i32 = 0;
const MID_ANALYZE_NEXT_STATEMENT: i32 = 1;
const MID_ANALYZE_STATEMENT: i32 = 2;
const MID_ANALYZE_TYPE: i32 = 4;

const SVC_PARSE_RESUME_LOCATION: i32 = 761;
const MID_NEW_RESUME_LOCATION_FROM_STRING: i32 = 1;
const MID_RESUME_LOCATION_BYTE_POSITION: i32 = 10;
const MID_FREE_RESUME_LOCATION: i32 = 14;

const SVC_ANALYZER_OPTIONS: i32 = 611;
const MID_NEW_ANALYZER_OPTIONS: i32 = 0;
const MID_SET_PRUNE_UNUSED_COLUMNS: i32 = 81;
const MID_SET_ALLOW_UNDECLARED_PARAMETERS: i32 = 58;
const MID_ADD_QUERY_PARAMETER: i32 = 4;
const MID_ADD_EXPRESSION_COLUMN: i32 = 2;
const MID_SET_PARSE_LOCATION_RECORD_TYPE: i32 = 78;
const MID_SET_LANGUAGE: i32 = 75;
const MID_SET_PARAMETER_MODE: i32 = 77;
const MID_SET_ERROR_MESSAGE_MODE: i32 = 70;
const MID_FREE_ANALYZER_OPTIONS: i32 = 87;

/// `ParameterMode::PARAMETER_POSITIONAL`: query parameters are written `?` and
/// matched by position. `GoogleSQL` numbers the enum from 1 (named = 1), so this is 2.
const PARAMETER_MODE_POSITIONAL: i32 = 2;

/// `ParseLocationRecordType::PARSE_LOCATION_RECORD_FULL_NODE_SCOPE`: record a
/// source byte range for every resolved node that maps to one.
const PARSE_LOCATION_RECORD_FULL_NODE_SCOPE: i32 = 2;

const SVC_TYPE_FACTORY: i32 = 1561;
const MID_NEW_TYPE_FACTORY: i32 = 0;
const MID_FREE_TYPE_FACTORY: i32 = 69;
const MID_GET_BIGNUMERIC: i32 = 46;
const MID_GET_BOOL: i32 = 47;
const MID_GET_BYTES: i32 = 48;
const MID_GET_DATE: i32 = 50;
const MID_GET_DATETIME: i32 = 51;
const MID_GET_DOUBLE: i32 = 52;
const MID_GET_GEOGRAPHY: i32 = 54;
const MID_GET_INT64: i32 = 56;
const MID_GET_INTERVAL: i32 = 57;
const MID_GET_JSON: i32 = 58;
const MID_GET_NUMERIC: i32 = 59;
const MID_GET_STRING: i32 = 60;
const MID_GET_TIME: i32 = 61;
const MID_GET_TIMESTAMP: i32 = 62;
const MID_MAKE_ARRAY_TYPE: i32 = 13;
const MID_MAKE_STRUCT_TYPE: i32 = 35;
const MID_MAKE_RANGE_TYPE: i32 = 31;
const MID_MAKE_MAP_TYPE: i32 = 24;
const MID_MAKE_ENUM_TYPE: i32 = 19;
const MID_MAKE_PROTO_TYPE: i32 = 27;

const SVC_SIMPLE_CATALOG: i32 = 1482;
const MID_NEW_SIMPLE_CATALOG: i32 = 0;
const MID_ADD_BUILTIN_FUNCTIONS_AND_TYPES: i32 = 3;
const MID_ADD_FUNCTION: i32 = 10;
const MID_ADD_TABLE_NAMED: i32 = 80;
const MID_ADD_CATALOG_NAMED: i32 = 5;
const MID_ADD_CONNECTION_NAMED: i32 = 7;
const MID_ADD_CONSTANT_NAMED: i32 = 9;
const MID_ADD_TYPE_NAMED: i32 = 86;
const MID_ADD_TABLE_VALUED_FUNCTION_NAMED: i32 = 83;
const MID_ADD_PROPERTY_GRAPH_NAMED: i32 = 74;
const MID_FREE_SIMPLE_CATALOG: i32 = 129;

const SVC_SIMPLE_TABLE: i32 = 1520;
const MID_NEW_SIMPLE_TABLE: i32 = 0;
const MID_ADD_COLUMN_OWNED: i32 = 5;
const MID_FREE_SIMPLE_TABLE: i32 = 30;

const SVC_SIMPLE_COLUMN: i32 = 1485;
const MID_NEW_SIMPLE_COLUMN: i32 = 0;
const MID_FREE_SIMPLE_COLUMN: i32 = 10;

const SVC_SIMPLE_CONNECTION: i32 = 1487;
const MID_NEW_SIMPLE_CONNECTION: i32 = 0;
const MID_FREE_SIMPLE_CONNECTION: i32 = 4;

const SVC_DESCRIPTOR_POOL: i32 = 2;
const MID_NEW_DESCRIPTOR_POOL: i32 = 0;
const MID_BUILD_FILE: i32 = 4;
const MID_FIND_ENUM_TYPE_BY_NAME: i32 = 13;
const MID_FIND_MESSAGE_TYPE_BY_NAME: i32 = 21;
const MID_FREE_DESCRIPTOR_POOL: i32 = 29;

const SVC_FILE_DESCRIPTOR_PROTO: i32 = 7;
const MID_NEW_FILE_DESCRIPTOR_PROTO: i32 = 0;
const MID_FREE_FILE_DESCRIPTOR_PROTO: i32 = 62;

/// `MessageLite` is the protobuf base service; `FileDescriptorProto` inherits it,
/// so a `FileDescriptorProto` handle can be populated from serialized bytes via
/// `ParseFromString` rather than field-by-field setter calls.
const SVC_MESSAGE_LITE: i32 = 10;
const MID_PARSE_FROM_STRING: i32 = 16;

/// Field numbers of a `FileDescriptorProto`: the file name and the repeated
/// `enum_type` (each an `EnumDescriptorProto`).
const FIELD_FDP_NAME: u32 = 1;
const FIELD_FDP_ENUM_TYPE: u32 = 5;

/// Field numbers of an `EnumDescriptorProto`: the enum name and its repeated
/// `value` (each an `EnumValueDescriptorProto`).
const FIELD_ENUM_NAME: u32 = 1;
const FIELD_ENUM_VALUE: u32 = 2;

/// Field numbers of an `EnumValueDescriptorProto`: the value name and number.
const FIELD_ENUM_VALUE_NAME: u32 = 1;
const FIELD_ENUM_VALUE_NUMBER: u32 = 2;

const SVC_FUNCTION_ARGUMENT_TYPE: i32 = 701;
const MID_NEW_FUNCTION_ARGUMENT_TYPE: i32 = 0;
/// `NewFunctionArgumentType4`: a templated (kind-only) argument type.
const MID_NEW_FUNCTION_ARGUMENT_TYPE_KIND: i32 = 1;
const MID_NEW_FUNCTION_ARGUMENT_TYPE_ANY_RELATION: i32 = 9;
const MID_NEW_FUNCTION_ARGUMENT_TYPE_RELATION_WITH_SCHEMA: i32 = 13;
/// `NewFunctionArgumentType5`: a kind-only argument type carrying `options`.
const MID_NEW_FUNCTION_ARGUMENT_TYPE_KIND_OPTIONS: i32 = 4;
/// `FunctionArgumentType::Options`, a non-owning view of the argument's options.
const MID_FUNCTION_ARGUMENT_TYPE_OPTIONS: i32 = 48;
const MID_FREE_FUNCTION_ARGUMENT_TYPE: i32 = 55;
/// `SignatureArgumentKind::ARG_TYPE_RELATION` as the ABI enum value (the proto
/// enum value is one lower).
const ARG_TYPE_RELATION: i32 = 10;

const SVC_FUNCTION_SIGNATURE: i32 = 708;
const MID_NEW_FUNCTION_SIGNATURE_WITH_OPTIONS: i32 = 2;
const MID_NEW_FUNCTION_SIGNATURE: i32 = 1;
const MID_FREE_FUNCTION_SIGNATURE: i32 = 46;

const SVC_FUNCTION_SIGNATURE_OPTIONS: i32 = 709;
const MID_NEW_FUNCTION_SIGNATURE_OPTIONS: i32 = 0;
const MID_FUNCTION_SIGNATURE_OPTIONS_ADD_REQUIRED_FEATURE: i32 = 2;
const MID_FUNCTION_SIGNATURE_OPTIONS_SET_IS_HIDDEN: i32 = 15;
const MID_FUNCTION_SIGNATURE_OPTIONS_SET_IS_INTERNAL: i32 = 16;
const MID_FREE_FUNCTION_SIGNATURE_OPTIONS: i32 = 21;

const SVC_FUNCTION: i32 = 700;
const MID_NEW_FUNCTION: i32 = 3;
const MID_FUNCTION_DESERIALIZE: i32 = 5;
const MID_FUNCTION_ADD_SIGNATURE: i32 = 6;
const MID_FUNCTION_GET_SIGNATURE: i32 = 19;
const MID_FREE_FUNCTION: i32 = 59;

const SVC_FUNCTION_PROTO: i32 = 706;
const MID_NEW_FUNCTION_PROTO: i32 = 0;
const MID_FREE_FUNCTION_PROTO: i32 = 59;

const MID_FUNCTION_SIGNATURE_ARGUMENT: i32 = 37;

/// Field numbers of the serialized `FunctionProto` tree that carries an
/// argument's cardinality (`FunctionArgumentTypeOptionsProto.cardinality`).
const FIELD_FUNCTION_PROTO_NAME_PATH: u32 = 1;
const FIELD_FUNCTION_PROTO_GROUP: u32 = 2;
const FIELD_FUNCTION_PROTO_MODE: u32 = 3;
const FIELD_FUNCTION_PROTO_SIGNATURE: u32 = 4;
const FIELD_SIGNATURE_PROTO_ARGUMENT: u32 = 1;
const FIELD_SIGNATURE_PROTO_RETURN_TYPE: u32 = 2;
const FIELD_FUNCTION_PROTO_OPTIONS: u32 = 5;
/// `FunctionOptionsProto` field numbers.
const FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_OVER_CLAUSE: u32 = 1;
const FIELD_FUNCTION_OPTIONS_PROTO_WINDOW_ORDERING_SUPPORT: u32 = 2;
const FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_WINDOW_FRAMING: u32 = 3;
const FIELD_FUNCTION_OPTIONS_PROTO_ARGUMENTS_ARE_COERCIBLE: u32 = 4;
const FIELD_FUNCTION_OPTIONS_PROTO_SQL_NAME: u32 = 7;
const FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_ORDER_BY: u32 = 10;
const FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_LIMIT: u32 = 12;
const FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_NULL_HANDLING_MODIFIER: u32 = 13;
const FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_SAFE_ERROR_MODE: u32 = 14;
const FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_HAVING_MODIFIER: u32 = 15;
const FIELD_ARGUMENT_PROTO_KIND: u32 = 1;
const FIELD_ARGUMENT_PROTO_TYPE: u32 = 2;
const FIELD_ARGUMENT_PROTO_OPTIONS: u32 = 3;
const FIELD_ARGUMENT_PROTO_NUM_OCCURRENCES: u32 = 4;
const FIELD_ARGUMENT_OPTIONS_PROTO_CARDINALITY: u32 = 1;
const FIELD_ARGUMENT_OPTIONS_PROTO_EXTRA_RELATION_COLUMNS_ALLOWED: u32 = 9;
const FIELD_ARGUMENT_OPTIONS_PROTO_RELATION_INPUT_SCHEMA: u32 = 10;
const FIELD_ARGUMENT_OPTIONS_PROTO_ARGUMENT_NAME: u32 = 11;
const FIELD_ARGUMENT_OPTIONS_PROTO_DEFAULT_VALUE: u32 = 17;
const FIELD_ARGUMENT_OPTIONS_PROTO_DEFAULT_VALUE_TYPE: u32 = 18;
const FIELD_ARGUMENT_OPTIONS_PROTO_NAMED_ARGUMENT_KIND: u32 = 25;
/// `ValueProto` field numbers of the scalar defaults.
const FIELD_VALUE_PROTO_INT64: u32 = 2;
const FIELD_VALUE_PROTO_BOOL: u32 = 5;
const FIELD_VALUE_PROTO_DOUBLE: u32 = 7;
const FIELD_VALUE_PROTO_STRING: u32 = 8;
const FIELD_VALUE_PROTO_BYTES: u32 = 9;
const FIELD_VALUE_PROTO_DATE: u32 = 10;
const FIELD_VALUE_PROTO_ARRAY: u32 = 13;
const FIELD_VALUE_PROTO_STRUCT: u32 = 14;
const FIELD_VALUE_PROTO_TIMESTAMP: u32 = 16;
const FIELD_VALUE_PROTO_NUMERIC: u32 = 20;
const FIELD_VALUE_PROTO_BIGNUMERIC: u32 = 21;
/// `ValueProto.Array.element` and `ValueProto.Struct.field`.
const FIELD_VALUE_PROTO_ELEMENT: u32 = 1;
/// `ValueProto.Timestamp.seconds` and `.nanos`.
const FIELD_VALUE_PROTO_SECONDS: u32 = 1;
const FIELD_VALUE_PROTO_NANOS: u32 = 2;
const FIELD_TYPE_PROTO_KIND: u32 = 1;
const FIELD_TYPE_PROTO_ARRAY: u32 = 2;
const FIELD_TYPE_PROTO_STRUCT: u32 = 3;
/// `ArrayTypeProto.element_type`, `StructTypeProto.field`, and the name/type of a
/// `StructFieldProto`.
const FIELD_ARRAY_TYPE_PROTO_ELEMENT: u32 = 1;
const FIELD_STRUCT_TYPE_PROTO_FIELD: u32 = 1;
const FIELD_STRUCT_FIELD_PROTO_NAME: u32 = 1;
const FIELD_STRUCT_FIELD_PROTO_TYPE: u32 = 2;
const TYPE_KIND_ARRAY: i32 = 16;
const TYPE_KIND_STRUCT: i32 = 17;
/// `SignatureArgumentKind::ARG_KIND_EXPR_FIXED` as the serialized proto enum
/// numbers it. The proto enum is one below the ABI enum used elsewhere in this
/// file (the ABI has a leading `__INVALID__` entry), so a template's ABI kind
/// is shifted down by [`PROTO_KIND_OFFSET`].
const ARG_KIND_FIXED_PROTO: i32 = 0;
const PROTO_KIND_OFFSET: i32 = 1;
/// `FunctionEnums::Mode::SCALAR` as the serialized proto enum numbers it (the
/// ABI enum above is offset by one).
const FUNCTION_PROTO_MODE_SCALAR: i32 = 1;
/// `TypeKind::TYPE_INT64`, the placeholder return type of the carrier function.
const TYPE_KIND_INT64: i32 = 2;

const SVC_PROCEDURE: i32 = 769;
const MID_NEW_PROCEDURE: i32 = 0;
const MID_FREE_PROCEDURE: i32 = 6;
const MID_ADD_PROCEDURE_NAMED: i32 = 72;

const SVC_TVF_RELATION: i32 = 1541;
const MID_NEW_TVF_RELATION: i32 = 0;
const MID_FREE_TVF_RELATION: i32 = 10;

const SVC_FIXED_OUTPUT_SCHEMA_TVF: i32 = 695;
const MID_NEW_FIXED_OUTPUT_SCHEMA_TVF: i32 = 1;
const MID_FREE_FIXED_OUTPUT_SCHEMA_TVF: i32 = 5;

const SVC_SIMPLE_PROPERTY_GRAPH: i32 = 1510;
const MID_NEW_SIMPLE_PROPERTY_GRAPH: i32 = 0;
const MID_ADD_GRAPH_EDGE_TABLE: i32 = 2;
const MID_ADD_GRAPH_LABEL: i32 = 3;
const MID_ADD_GRAPH_NODE_TABLE: i32 = 4;
const MID_ADD_GRAPH_PROPERTY_DECLARATION: i32 = 5;
const MID_FREE_SIMPLE_PROPERTY_GRAPH: i32 = 14;

const SVC_GRAPH_NODE_TABLE: i32 = 1501;
const MID_NEW_GRAPH_NODE_TABLE: i32 = 0;

const SVC_GRAPH_EDGE_TABLE: i32 = 1495;
const MID_NEW_GRAPH_EDGE_TABLE: i32 = 0;

const SVC_GRAPH_NODE_TABLE_REFERENCE: i32 = 1502;
const MID_NEW_GRAPH_NODE_TABLE_REFERENCE: i32 = 0;

const SVC_GRAPH_ELEMENT_LABEL: i32 = 1498;
const MID_NEW_GRAPH_ELEMENT_LABEL: i32 = 0;

const SVC_GRAPH_PROPERTY_DECLARATION: i32 = 1504;
const MID_NEW_GRAPH_PROPERTY_DECLARATION: i32 = 0;

const SVC_GRAPH_PROPERTY_DEFINITION: i32 = 1506;
const MID_NEW_GRAPH_PROPERTY_DEFINITION: i32 = 0;

/// Field numbers of a `TVFRelationProto` (its repeated columns) and of a
/// `TVFRelationColumnProto` (name and type), the wire form of a relation schema.
const FIELD_TVF_RELATION_PROTO_COLUMN: u32 = 1;
const FIELD_TVF_RELATION_COLUMN_PROTO_NAME: u32 = 1;
const FIELD_TVF_RELATION_COLUMN_PROTO_TYPE: u32 = 2;

/// Field numbers of a `TVFRelation::Column` (`TVFSchemaColumn`) submessage: the
/// column name and its type handle.
const FIELD_TVF_COLUMN_NAME: u32 = 4;
const FIELD_TVF_COLUMN_TYPE: u32 = 6;

const SVC_SIMPLE_CONSTANT: i32 = 1489;
const MID_NEW_SIMPLE_CONSTANT: i32 = 0;
const MID_FREE_SIMPLE_CONSTANT: i32 = 8;

const SVC_VALUE: i32 = 1570;
const MID_NEW_VALUE_BOOL: i32 = 3;
const MID_NEW_VALUE_DOUBLE: i32 = 9;
const MID_NEW_VALUE_INT64: i32 = 18;
const MID_NEW_VALUE_STRING: i32 = 45;
const MID_FREE_VALUE: i32 = 162;

/// `FunctionEnums::Mode::SCALAR` — a plain scalar function.
const FUNCTION_MODE_SCALAR: i32 = 2;
/// `FunctionEnums::Mode::AGGREGATE` — an aggregate function (e.g. `SUM`).
const FUNCTION_MODE_AGGREGATE: i32 = 3;
const FUNCTION_MODE_ANALYTIC: i32 = 4;

// `FunctionOptions` field numbers inside the `NewFunction3` options submessage.
const FUNCTION_OPTIONS_HIDE_SUPPORTED_SIGNATURES: u32 = 10;
const FUNCTION_OPTIONS_SQL_NAME: u32 = 19;
const FUNCTION_OPTIONS_SUPPORTS_DISTINCT_MODIFIER: u32 = 22;
const FUNCTION_OPTIONS_SUPPORTS_GROUP_BY_MODIFIER: u32 = 23;
const FUNCTION_OPTIONS_SUPPORTS_HAVING_MODIFIER: u32 = 25;
const FUNCTION_OPTIONS_SUPPORTS_LIMIT: u32 = 26;
const FUNCTION_OPTIONS_SUPPORTS_NULL_HANDLING_MODIFIER: u32 = 27;
const FUNCTION_OPTIONS_SUPPORTS_ORDER_BY: u32 = 28;
const FUNCTION_OPTIONS_SUPPORTS_OVER_CLAUSE: u32 = 29;
const FUNCTION_OPTIONS_SUPPORTS_SAFE_ERROR_MODE: u32 = 30;
const FUNCTION_OPTIONS_SUPPORTS_WHERE_MODIFIER: u32 = 31;
const FUNCTION_OPTIONS_SUPPORTS_WINDOW_FRAMING: u32 = 32;

/// `ResolvedNodeKind` wire values passed to `AddSupportedStatementKind` to
/// restrict which statement kinds the analyzer resolves (see [`StatementKind`]).
const NODE_KIND_QUERY_STMT: i32 = 39;
const NODE_KIND_CREATE_TABLE_AS_SELECT_STMT: i32 = 41;
const NODE_KIND_CREATE_VIEW_STMT: i32 = 42;
const NODE_KIND_CREATE_EXTERNAL_TABLE_STMT: i32 = 43;
const NODE_KIND_INSERT_STMT: i32 = 64;
const NODE_KIND_DELETE_STMT: i32 = 65;
const NODE_KIND_UPDATE_STMT: i32 = 67;
const NODE_KIND_CREATE_ROW_ACCESS_POLICY_STMT: i32 = 74;
const NODE_KIND_CREATE_FUNCTION_STMT: i32 = 77;
const NODE_KIND_CREATE_TABLE_STMT: i32 = 91;
const NODE_KIND_MERGE_STMT: i32 = 102;
const NODE_KIND_CREATE_MATERIALIZED_VIEW_STMT: i32 = 120;

/// `LanguageFeature` wire values passed to `DisableLanguageFeature` to turn a
/// feature off (see [`LanguageFeature`]).
const FEATURE_ANALYTIC_FUNCTIONS: i32 = 2;
const FEATURE_TABLESAMPLE: i32 = 3;
const FEATURE_NUMERIC_TYPE: i32 = 17;
const FEATURE_GEOGRAPHY: i32 = 26;
const FEATURE_NAMED_ARGUMENTS: i32 = 32;
const FEATURE_JSON_TYPE: i32 = 44;
const FEATURE_INTERVAL_TYPE: i32 = 50;
const FEATURE_QUALIFY: i32 = 13034;
/// `num_occurrences` for a required argument in a signature (exactly one).
const ARGUMENT_REQUIRED_OCCURRENCES: i32 = 1;
/// `num_occurrences` of an argument whose cardinality comes from its options.
const ARGUMENT_UNSPECIFIED_OCCURRENCES: i32 = -1;
/// Group name assigned to functions registered through [`Catalog::functions`].
const USER_FUNCTION_GROUP: &str = "UDF";

/// Field of `BuiltinFunctionOptions` that carries the `LanguageOptions` handle.
const FIELD_BUILTIN_OPTIONS_LANGUAGE: u32 = 4;

const SVC_ANALYZER_OUTPUT: i32 = 615;
const MID_FREE_ANALYZER_OUTPUT: i32 = 12;

/// A column type that a user table can expose to the analyzer.
///
/// Each scalar variant maps to a `TypeFactory` accessor for the corresponding
/// `GoogleSQL` type; [`Array`](Self::Array) wraps an element type, built
/// recursively (so `ARRAY<STRING>` is `Array(Box::new(String))`).
///
/// Marked `#[non_exhaustive]` because `GoogleSQL` has more types than are modelled
/// here; adding a variant later must not be a breaking change for callers that
/// match on it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColumnType {
    /// 64-bit signed integer (`INT64`).
    Int64,
    /// Variable-length string (`STRING`).
    String,
    /// Boolean (`BOOL`).
    Bool,
    /// Double-precision float (`FLOAT64`).
    Float64,
    /// Variable-length bytes (`BYTES`).
    Bytes,
    /// Calendar date (`DATE`).
    Date,
    /// Date and time with no time zone (`DATETIME`).
    Datetime,
    /// Time of day (`TIME`).
    Time,
    /// Absolute point in time (`TIMESTAMP`).
    Timestamp,
    /// Exact decimal with fixed precision and scale (`NUMERIC`).
    Numeric,
    /// Exact decimal with extended precision and scale (`BIGNUMERIC`).
    BigNumeric,
    /// JSON value (`JSON`).
    Json,
    /// Duration between two points in time (`INTERVAL`).
    Interval,
    /// Geospatial value (`GEOGRAPHY`).
    Geography,
    /// An array of a given element type (`ARRAY<T>`). `GoogleSQL` forbids arrays of
    /// arrays, so a nested `Array` element is rejected during analysis.
    Array(Box<Self>),
    /// A struct with named, typed fields (`STRUCT<name T, ...>`), in order.
    Struct(Vec<StructField>),
    /// A contiguous range over an ordered element type (`RANGE<T>`). `GoogleSQL`
    /// allows only `DATE`, `DATETIME`, or `TIMESTAMP` elements; any other element
    /// is rejected during analysis.
    Range(Box<Self>),
    /// A map from a key type to a value type (`MAP<K, V>`). The key type must
    /// support grouping; the value type is unrestricted.
    Map(Box<Self>, Box<Self>),
    /// A protobuf message type, by its full name (e.g. `my.package.Person`). The
    /// message must be declared in one of the catalog's
    /// [`proto_files`](Catalog::proto_files); it is looked up in the descriptor
    /// pool built from them.
    Proto(String),
}

/// A named field of a [`ColumnType::Struct`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructField {
    /// The field name as referenced in SQL (e.g. `s.x`).
    pub name: String,
    /// The field's type.
    pub ty: ColumnType,
}

impl ColumnType {
    /// The `TypeKind` enum value of a scalar type, or `None` for a constructed
    /// type (e.g. [`Array`](Self::Array)).
    const fn scalar_type_kind(&self) -> Option<i32> {
        Some(match self {
            Self::Int64 => 2,
            Self::Bool => 5,
            Self::Float64 => 7,
            Self::String => 8,
            Self::Bytes => 9,
            Self::Date => 10,
            Self::Timestamp => 19,
            Self::Time => 20,
            Self::Datetime => 21,
            Self::Geography => 22,
            Self::Numeric => 23,
            Self::BigNumeric => 24,
            Self::Json => 26,
            Self::Interval => 27,
            Self::Array(_)
            | Self::Struct(_)
            | Self::Range(_)
            | Self::Map(_, _)
            | Self::Proto(_) => return None,
        })
    }

    /// The serialized `TypeProto`, recursing into array elements and struct
    /// fields. A range, map or proto type is rejected.
    fn type_proto(&self) -> Result<Vec<u8>, Error> {
        if let Some(kind) = self.scalar_type_kind() {
            return Ok(type_proto(kind));
        }
        let mut proto = Vec::new();
        match self {
            Self::Array(element) => {
                pb::append_int32(&mut proto, FIELD_TYPE_PROTO_KIND, TYPE_KIND_ARRAY);
                let mut array = Vec::new();
                pb::append_submessage(
                    &mut array,
                    FIELD_ARRAY_TYPE_PROTO_ELEMENT,
                    &element.type_proto()?,
                );
                pb::append_submessage(&mut proto, FIELD_TYPE_PROTO_ARRAY, &array);
            }
            Self::Struct(fields) => {
                pb::append_int32(&mut proto, FIELD_TYPE_PROTO_KIND, TYPE_KIND_STRUCT);
                let mut struct_type = Vec::new();
                for field in fields {
                    let mut field_proto = Vec::new();
                    pb::append_string(&mut field_proto, FIELD_STRUCT_FIELD_PROTO_NAME, &field.name);
                    pb::append_submessage(
                        &mut field_proto,
                        FIELD_STRUCT_FIELD_PROTO_TYPE,
                        &field.ty.type_proto()?,
                    );
                    pb::append_submessage(
                        &mut struct_type,
                        FIELD_STRUCT_TYPE_PROTO_FIELD,
                        &field_proto,
                    );
                }
                pb::append_submessage(&mut proto, FIELD_TYPE_PROTO_STRUCT, &struct_type);
            }
            _ => {
                return Err(Error::Protocol(
                    "an optional or repeated argument must not be a range, map or proto type"
                        .to_owned(),
                ));
            }
        }
        Ok(proto)
    }

    /// The `TypeFactory` getter method id for a scalar type, or `None` for a
    /// constructed type (e.g. [`Array`](Self::Array)) that needs a builder.
    const fn scalar_type_factory_mid(&self) -> Option<i32> {
        Some(match self {
            Self::Int64 => MID_GET_INT64,
            Self::String => MID_GET_STRING,
            Self::Bool => MID_GET_BOOL,
            Self::Float64 => MID_GET_DOUBLE,
            Self::Bytes => MID_GET_BYTES,
            Self::Date => MID_GET_DATE,
            Self::Datetime => MID_GET_DATETIME,
            Self::Time => MID_GET_TIME,
            Self::Timestamp => MID_GET_TIMESTAMP,
            Self::Numeric => MID_GET_NUMERIC,
            Self::BigNumeric => MID_GET_BIGNUMERIC,
            Self::Json => MID_GET_JSON,
            Self::Interval => MID_GET_INTERVAL,
            Self::Geography => MID_GET_GEOGRAPHY,
            Self::Array(_)
            | Self::Struct(_)
            | Self::Range(_)
            | Self::Map(_, _)
            | Self::Proto(_) => return None,
        })
    }
}

/// A column of a user-defined table: its name and type.
#[derive(Debug, Clone)]
pub struct ColumnDef {
    /// The column name as referenced in SQL.
    pub name: String,
    /// The column's type.
    pub ty: ColumnType,
}

/// A user-defined table registered into the catalog before analysis.
#[derive(Debug, Clone)]
pub struct TableDef {
    /// The table name as referenced in SQL.
    pub name: String,
    /// The table's columns, in declaration order.
    pub columns: Vec<ColumnDef>,
}

/// The type of one argument (or the return value) of a [`SignatureDef`]: either
/// a concrete [`ColumnType`] or a template that the analyzer binds per call.
///
/// A [`ColumnType`] converts into [`ArgumentType::Fixed`] via `From`, so
/// signatures with only concrete types read as before. Templates sharing an
/// index (`Any(1)` twice) must bind to the same type in a call, and a template
/// return type is resolved from the arguments it shares an index with.
///
/// Marked `#[non_exhaustive]` so further template kinds can be added without a
/// breaking change.
///
/// ```
/// use googlesql::{ArgumentType, ColumnType, FunctionDef};
///
/// // my_identity(ANY TYPE) -> ANY TYPE: the result follows the argument.
/// let identity = FunctionDef::scalar("my_identity", [ArgumentType::Any(1)], ArgumentType::Any(1));
/// // my_first(ARRAY<T>) -> T
/// let first = FunctionDef::scalar("my_first", [ArgumentType::ArrayAny(1)], ArgumentType::Any(1));
/// // Fixed and template arguments mix freely.
/// let mixed = FunctionDef::scalar(
///     "my_nth",
///     [ArgumentType::ArrayAny(1), ColumnType::Int64.into()],
///     ArgumentType::Any(1),
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ArgumentType {
    /// A concrete type the argument must be (coercible to).
    Fixed(ColumnType),
    /// `ANY TYPE` template `T<n>` (`n` in `1..=5`): any type, bound per call.
    Any(u8),
    /// `ARRAY<T<n>>` template (`n` in `1..=5`): an array whose element type is `T<n>`.
    ArrayAny(u8),
    /// Any PROTO type.
    ProtoAny,
    /// Any STRUCT type.
    StructAny,
    /// Any ENUM type.
    EnumAny,
    /// Any type, with no relation to other arguments (`ANY TYPE` that never binds).
    Arbitrary,
    /// `RANGE<T1>` template: a range whose element type is `T1`.
    RangeAny,
}

impl From<ColumnType> for ArgumentType {
    fn from(ty: ColumnType) -> Self {
        Self::Fixed(ty)
    }
}

impl ArgumentType {
    /// The `SignatureArgumentKind` enum value for a template, or `None` for a
    /// [`Fixed`](Self::Fixed) type (which is registered by its type handle).
    fn template_kind(&self) -> Result<Option<i32>, Error> {
        // `SignatureArgumentKind` values; templates 3..=5 skip over unrelated kinds.
        const ANY: [i32; 5] = [2, 3, 24, 26, 28];
        const ARRAY_ANY: [i32; 5] = [4, 5, 25, 27, 29];
        let pick = |kinds: &[i32; 5], n: u8, what: &str| {
            usize::from(n)
                .checked_sub(1)
                .and_then(|i| kinds.get(i).copied())
                .map(Some)
                .ok_or_else(|| {
                    Error::Protocol(format!("{what} template index must be 1..=5, got {n}"))
                })
        };
        match self {
            Self::Fixed(_) => Ok(None),
            Self::Any(n) => pick(&ANY, *n, "Any"),
            Self::ArrayAny(n) => pick(&ARRAY_ANY, *n, "ArrayAny"),
            Self::ProtoAny => Ok(Some(6)),
            Self::StructAny => Ok(Some(7)),
            Self::EnumAny => Ok(Some(8)),
            Self::Arbitrary => Ok(Some(9)),
            Self::RangeAny => Ok(Some(19)),
        }
    }
}

/// How many times an argument of a [`SignatureDef`] may occur in a call
/// (`FunctionEnums::ArgumentCardinality`).
///
/// `GoogleSQL` only accepts an optional or repeated argument after every
/// required one, so list the [`Required`](Self::Required) arguments first.
///
/// ```
/// use googlesql::{ArgumentCardinality, ColumnType, SignatureDef};
///
/// // my_round(x INT64 [, digits INT64])
/// let round = SignatureDef::new([ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
///     .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Optional]);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ArgumentCardinality {
    /// The argument must appear exactly once.
    #[default]
    Required,
    /// The argument may appear any number of times, including none.
    Repeated,
    /// The argument may appear at most once.
    Optional,
}

impl ArgumentCardinality {
    /// The `FunctionEnums::ArgumentCardinality` enum value.
    const fn proto_value(self) -> i32 {
        match self {
            Self::Required => 0,
            Self::Repeated => 1,
            Self::Optional => 2,
        }
    }
}

/// How a named argument may be passed (`FunctionEnums::NamedArgumentKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum NamedArgumentKind {
    /// The argument can be passed by position or as `name => value`.
    #[default]
    PositionalOrNamed,
    /// The argument can only be passed as `name => value`.
    NamedOnly,
    /// The argument can only be passed by position.
    PositionalOnly,
}

impl NamedArgumentKind {
    /// The `FunctionEnums::NamedArgumentKind` enum value.
    const fn proto_value(self) -> i32 {
        match self {
            Self::PositionalOnly => 1,
            Self::PositionalOrNamed => 2,
            Self::NamedOnly => 3,
        }
    }
}

/// The default value of an optional argument, used when a call omits it. The
/// value's type must be the argument's type; a mismatch is reported as
/// [`Error::GoogleSql`](crate::Error::GoogleSql) when the signature is used.
///
/// On a template argument ([`ArgumentType::Any`] and the like) the default also
/// fixes the type the argument takes when omitted, so it is derived from the
/// value (an [`Array`](Self::Array) names its element type for that reason).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum DefaultValue {
    /// An `INT64` default.
    Int64(i64),
    /// A `BOOL` default.
    Bool(bool),
    /// A `DOUBLE` default.
    Double(f64),
    /// A `STRING` default.
    String(String),
    /// A `BYTES` default.
    Bytes(Vec<u8>),
    /// A `DATE` default, as days since 1970-01-01.
    Date(i32),
    /// A `TIMESTAMP` default: `seconds` since the Unix epoch plus `nanos`
    /// nanoseconds.
    Timestamp {
        /// Whole seconds since 1970-01-01T00:00:00Z.
        seconds: i64,
        /// Nanoseconds within the second.
        nanos: i32,
    },
    /// A `NUMERIC` default as a decimal string (`[+-]digits[.digits]`, at most 9
    /// fractional digits). Anything else is rejected when the catalog is registered.
    Numeric(String),
    /// A `BIGNUMERIC` default as a decimal string (at most 38 fractional digits).
    BigNumeric(String),
    /// An `ARRAY<element>` default.
    Array {
        /// The element type (needed for an empty array and for template arguments).
        element: ColumnType,
        /// The elements, each a default of the element type.
        values: Vec<Self>,
    },
    /// A `STRUCT` default: the fields in order, with their names.
    Struct(Vec<(String, Self)>),
}

impl DefaultValue {
    /// The serialized `ValueProto`.
    fn value_proto(&self) -> Result<Vec<u8>, Error> {
        let mut proto = Vec::new();
        match self {
            Self::Int64(v) => pb::append_int64(&mut proto, FIELD_VALUE_PROTO_INT64, *v),
            Self::Bool(v) => pb::append_bool(&mut proto, FIELD_VALUE_PROTO_BOOL, *v),
            Self::Double(v) => pb::append_double(&mut proto, FIELD_VALUE_PROTO_DOUBLE, *v),
            Self::String(v) => pb::append_string(&mut proto, FIELD_VALUE_PROTO_STRING, v),
            // A `bytes` field is length-delimited like a submessage.
            Self::Bytes(v) => pb::append_submessage(&mut proto, FIELD_VALUE_PROTO_BYTES, v),
            Self::Date(days) => pb::append_int32(&mut proto, FIELD_VALUE_PROTO_DATE, *days),
            Self::Timestamp { seconds, nanos } => {
                let mut timestamp = Vec::new();
                pb::append_int64(&mut timestamp, FIELD_VALUE_PROTO_SECONDS, *seconds);
                pb::append_int32(&mut timestamp, FIELD_VALUE_PROTO_NANOS, *nanos);
                pb::append_submessage(&mut proto, FIELD_VALUE_PROTO_TIMESTAMP, &timestamp);
            }
            Self::Numeric(text) => pb::append_submessage(
                &mut proto,
                FIELD_VALUE_PROTO_NUMERIC,
                &decimal::encode(text, decimal::NUMERIC_SCALE, decimal::NUMERIC_BYTES)?,
            ),
            Self::BigNumeric(text) => pb::append_submessage(
                &mut proto,
                FIELD_VALUE_PROTO_BIGNUMERIC,
                &decimal::encode(text, decimal::BIGNUMERIC_SCALE, decimal::BIGNUMERIC_BYTES)?,
            ),
            Self::Array { values, .. } => pb::append_submessage(
                &mut proto,
                FIELD_VALUE_PROTO_ARRAY,
                &Self::elements_proto(values)?,
            ),
            Self::Struct(fields) => pb::append_submessage(
                &mut proto,
                FIELD_VALUE_PROTO_STRUCT,
                &Self::elements_proto(fields.iter().map(|(_, value)| value))?,
            ),
        }
        Ok(proto)
    }

    /// The serialized `ValueProto.Array` or `ValueProto.Struct`: one
    /// `ValueProto` per element or field, in order.
    fn elements_proto<'a>(values: impl IntoIterator<Item = &'a Self>) -> Result<Vec<u8>, Error> {
        let mut elements = Vec::new();
        for value in values {
            pb::append_submessage(
                &mut elements,
                FIELD_VALUE_PROTO_ELEMENT,
                &value.value_proto()?,
            );
        }
        Ok(elements)
    }

    /// The type of the value, used as `default_value_type` on a template argument.
    fn column_type(&self) -> ColumnType {
        match self {
            Self::Int64(_) => ColumnType::Int64,
            Self::Bool(_) => ColumnType::Bool,
            Self::Double(_) => ColumnType::Float64,
            Self::String(_) => ColumnType::String,
            Self::Bytes(_) => ColumnType::Bytes,
            Self::Date(_) => ColumnType::Date,
            Self::Timestamp { .. } => ColumnType::Timestamp,
            Self::Numeric(_) => ColumnType::Numeric,
            Self::BigNumeric(_) => ColumnType::BigNumeric,
            Self::Array { element, .. } => ColumnType::Array(Box::new(element.clone())),
            Self::Struct(fields) => ColumnType::Struct(
                fields
                    .iter()
                    .map(|(name, value)| StructField {
                        name: name.clone(),
                        ty: value.column_type(),
                    })
                    .collect(),
            ),
        }
    }
}

/// The name and default value of one argument of a [`SignatureDef`] or [`TvfDef`].
///
/// A name lets a call pass the argument as `name => value` (the
/// [`NamedArguments`](LanguageFeature::NamedArguments) language feature must be
/// enabled). A default requires the argument to be
/// [`Optional`](ArgumentCardinality::Optional).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ArgumentOptions {
    /// The argument name.
    pub name: Option<String>,
    /// How the argument may be passed. Requires a [`name`](Self::name): a non-default
    /// kind on an unnamed argument is rejected when the catalog is registered.
    pub named_kind: NamedArgumentKind,
    /// The value used when the call omits the argument.
    pub default: Option<DefaultValue>,
}

impl ArgumentOptions {
    /// Whether these options leave the argument unnamed and without a default.
    const fn is_empty(&self) -> bool {
        self.name.is_none() && self.default.is_none()
    }
}

/// One call signature of a [`FunctionDef`]: the argument types a call is checked
/// against and the type it then returns.
///
/// Marked `#[non_exhaustive]` so later slices (signature options) can add
/// fields without breaking callers; build it with [`SignatureDef::new`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SignatureDef {
    /// The argument types, in order; each call argument is checked against these.
    pub arguments: Vec<ArgumentType>,
    /// The type a call matching this signature returns.
    pub return_type: ArgumentType,
    /// The optional per-signature flags; see [`FunctionSignatureOptions`].
    pub options: FunctionSignatureOptions,
    /// The cardinality of each argument; empty means every argument is required.
    /// Set it with [`with_cardinalities`](Self::with_cardinalities).
    pub cardinalities: Vec<ArgumentCardinality>,
    /// The name and default of each argument; empty means none has either.
    /// Set it with [`with_argument_options`](Self::with_argument_options).
    pub argument_options: Vec<ArgumentOptions>,
}

impl SignatureDef {
    /// A signature taking `arguments` (all required) and returning `return_type`.
    /// Each type may be a [`ColumnType`] or an [`ArgumentType`] template.
    #[must_use]
    pub fn new<A: Into<ArgumentType>>(
        arguments: impl IntoIterator<Item = A>,
        return_type: impl Into<ArgumentType>,
    ) -> Self {
        Self {
            arguments: arguments.into_iter().map(Into::into).collect(),
            return_type: return_type.into(),
            options: FunctionSignatureOptions::new(),
            cardinalities: Vec::new(),
            argument_options: Vec::new(),
        }
    }

    /// Sets how often each argument may occur, one entry per argument in order.
    /// A length other than the argument count is rejected when the catalog is
    /// registered. Optional and repeated arguments may be a templated
    /// [`ArgumentType`] or any [`ColumnType`] but a range, map or proto.
    #[must_use]
    pub fn with_cardinalities(
        mut self,
        cardinalities: impl IntoIterator<Item = ArgumentCardinality>,
    ) -> Self {
        self.cardinalities = cardinalities.into_iter().collect();
        self
    }

    /// Sets the name and default of each argument, one entry per argument in
    /// order. A length other than the argument count is rejected when the catalog
    /// is registered.
    #[must_use]
    pub fn with_argument_options(
        mut self,
        options: impl IntoIterator<Item = ArgumentOptions>,
    ) -> Self {
        self.argument_options = options.into_iter().collect();
        self
    }

    /// Sets the signature's [`FunctionSignatureOptions`].
    #[must_use]
    pub fn with_options(mut self, options: FunctionSignatureOptions) -> Self {
        self.options = options;
        self
    }
}

/// Optional per-signature flags of a [`SignatureDef`] (`GoogleSQL`'s
/// `FunctionSignatureOptions`).
///
/// Only the flags that change analysis are exposed. `is_deprecated` is not: it
/// behaves exactly like `is_hidden` (and no deprecation warning is reachable
/// through the crate).
///
/// ```
/// use googlesql::{
///     ColumnType, FunctionDef, FunctionSignatureOptions, LanguageFeature, SignatureDef,
/// };
///
/// // f(INT64) is only chosen while QUALIFY is enabled; f(STRING) is always there.
/// let f = FunctionDef::new("f")
///     .with_signature(
///         SignatureDef::new([ColumnType::Int64], ColumnType::Int64).with_options(
///             FunctionSignatureOptions::new()
///                 .with_required_language_feature(LanguageFeature::Qualify),
///         ),
///     )
///     .with_signature(SignatureDef::new([ColumnType::String], ColumnType::String));
/// ```
///
/// `FunctionSignatureOptions::default()` behaves like a signature registered
/// without options. Build one with [`FunctionSignatureOptions::new`] and the
/// `with_*` methods.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionSignatureOptions {
    /// Omits the signature from the signature list of a "No matching signature"
    /// error; when no visible signature is left, the error is "Function not
    /// found". A hidden signature still resolves a matching call. Default `false`.
    pub is_hidden: bool,
    /// Makes the analyzer never select the signature: a call that only it would
    /// match fails as if it were not registered. Default `false`.
    pub is_internal: bool,
    /// Language features that must all be enabled for the signature to be chosen
    /// (see [`Module::set_language_version`] and
    /// [`Module::enable_only_language_features`]); otherwise the analyzer
    /// skips it and tries the other overloads. Default empty.
    pub required_language_features: Vec<LanguageFeature>,
}

impl FunctionSignatureOptions {
    /// Options that leave the signature's behavior unchanged.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets [`is_hidden`](Self::is_hidden).
    #[must_use]
    pub const fn with_is_hidden(mut self, value: bool) -> Self {
        self.is_hidden = value;
        self
    }

    /// Sets [`is_internal`](Self::is_internal).
    #[must_use]
    pub const fn with_is_internal(mut self, value: bool) -> Self {
        self.is_internal = value;
        self
    }

    /// Adds a language feature the signature requires.
    #[must_use]
    pub fn with_required_language_feature(mut self, feature: LanguageFeature) -> Self {
        self.required_language_features.push(feature);
        self
    }

    /// Whether this equals the defaults, so the plain constructor can be used.
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A user-defined function (scalar or aggregate) registered into the catalog
/// before analysis.
///
/// Registering it lets a call such as `my_add(1, 2)` resolve, type-checked
/// against the declared argument types and yielding the declared return type. A
/// function may carry several [`SignatureDef`]s (overloads); the analyzer picks
/// the one matching the call's argument types, so the return type can differ per
/// call.
///
/// # Names
///
/// Function names compare case-insensitively. A name must not be a `GoogleSQL`
/// builtin function name (`first`, `abs`, `count`, `if`, ...; including internal
/// `$`-prefixed ones) and must be unique within its [`Catalog`]: the guest aborts
/// on either collision, so analysis fails up front with [`Error::Protocol`]
/// instead. The builtin check applies to the top-level catalog only; a
/// [`NamedCatalog`] receives no builtins, so it may reuse a builtin name. The
/// list is fixed regardless of [`Module::set_language_version`], so a name only
/// reserved by a newer language version is rejected under older versions too.
///
/// Marked `#[non_exhaustive]` so new options can be added without breaking
/// callers; build it with [`FunctionDef::new`] and the `with_*` methods, or with
/// the [`scalar`](Self::scalar) / [`aggregate`](Self::aggregate) shortcuts for a
/// single signature.
///
/// ```
/// use googlesql::{ColumnType, FunctionDef, SignatureDef};
///
/// let my_abs = FunctionDef::new("my_abs")
///     .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64))
///     .with_signature(SignatureDef::new([ColumnType::Float64], ColumnType::Float64));
/// let my_add = FunctionDef::scalar(
///     "my_add",
///     [ColumnType::Int64, ColumnType::Int64],
///     ColumnType::Int64,
/// );
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FunctionDef {
    /// The function name as called in SQL.
    pub name: String,
    /// The overloads. A function must have at least one signature to be
    /// registered; analysis fails with [`Error::Protocol`] otherwise.
    pub signatures: Vec<SignatureDef>,
    /// Whether the function is scalar, aggregate or analytic; controls how calls
    /// to it may be written (an aggregate must be called with aggregate
    /// semantics, an analytic function with an `OVER` clause).
    pub kind: FunctionKind,
    /// The optional behavior flags; see [`FunctionOptions`].
    pub options: FunctionOptions,
}

impl FunctionDef {
    /// A scalar function named `name` with no signatures yet; add them with
    /// [`with_signature`](Self::with_signature).
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            signatures: Vec::new(),
            kind: FunctionKind::Scalar,
            options: FunctionOptions::new(),
        }
    }

    /// A scalar function with the single signature `arguments -> return_type`.
    #[must_use]
    pub fn scalar<A: Into<ArgumentType>>(
        name: impl Into<String>,
        arguments: impl IntoIterator<Item = A>,
        return_type: impl Into<ArgumentType>,
    ) -> Self {
        Self::new(name).with_signature(SignatureDef::new(arguments, return_type))
    }

    /// An aggregate function with the single signature `arguments -> return_type`.
    #[must_use]
    pub fn aggregate<A: Into<ArgumentType>>(
        name: impl Into<String>,
        arguments: impl IntoIterator<Item = A>,
        return_type: impl Into<ArgumentType>,
    ) -> Self {
        Self::scalar(name, arguments, return_type).with_kind(FunctionKind::Aggregate)
    }

    /// Sets whether the function is scalar, aggregate or analytic.
    #[must_use]
    pub const fn with_kind(mut self, kind: FunctionKind) -> Self {
        self.kind = kind;
        self
    }

    /// Sets the function's [`FunctionOptions`].
    #[must_use]
    pub fn with_options(mut self, options: FunctionOptions) -> Self {
        self.options = options;
        self
    }

    /// Adds an overload.
    #[must_use]
    pub fn with_signature(mut self, signature: SignatureDef) -> Self {
        self.signatures.push(signature);
        self
    }
}

/// How a registered [`FunctionDef`] is invoked in SQL.
///
/// Marked `#[non_exhaustive]` because `GoogleSQL` may gain more modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum FunctionKind {
    /// A plain scalar function, called once per row (e.g. `LOWER(x)`).
    #[default]
    Scalar,
    /// An aggregate function, called over a group of rows (e.g. `SUM(x)`).
    Aggregate,
    /// An analytic (window) function, called as `f(x) OVER (...)` (e.g.
    /// `RANK() OVER (...)`). It cannot be called without an `OVER` clause.
    Analytic,
}

impl FunctionKind {
    /// The `FunctionEnums::Mode` wire value passed to `NewFunction`.
    const fn mode(self) -> i32 {
        match self {
            Self::Scalar => FUNCTION_MODE_SCALAR,
            Self::Aggregate => FUNCTION_MODE_AGGREGATE,
            Self::Analytic => FUNCTION_MODE_ANALYTIC,
        }
    }
}

/// Whether a window function's `OVER` clause may carry `ORDER BY`
/// (`FunctionEnums::WindowOrderSupport`).
///
/// Only meaningful for a function that supports `OVER` (an analytic function, or
/// an aggregate with [`FunctionOptions::supports_over_clause`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum WindowOrderSupport {
    /// `OVER (ORDER BY ...)` is rejected.
    #[default]
    Unsupported,
    /// `OVER (ORDER BY ...)` is allowed but not required.
    Optional,
    /// `OVER` must have an `ORDER BY` (e.g. `RANK`, `LAG`).
    Required,
}

impl WindowOrderSupport {
    /// The serialized `FunctionEnums::WindowOrderSupport` proto value, which is
    /// 0-based (the ABI enum is 1-based; mixing them silently reads as
    /// `Unsupported`).
    const fn proto_value(self) -> i32 {
        match self {
            Self::Unsupported => 0,
            Self::Optional => 1,
            Self::Required => 2,
        }
    }
}

/// Optional behavior flags of a [`FunctionDef`] (`GoogleSQL`'s `FunctionOptions`).
///
/// Each flag controls whether the analyzer accepts a call-site construct for
/// the function; the defaults match `GoogleSQL`'s own, so a default
/// `FunctionOptions` behaves like a function registered without options. Build
/// one with [`FunctionOptions::new`] and the `with_*` methods.
///
/// Only the options whose effect shows up in analysis are exposed. The rest of
/// `GoogleSQL`'s `FunctionOptions` has no observable effect through this crate
/// (`is_deprecated`, `allow_external_usage`, `arguments_are_coercible`,
/// `may_suppress_side_effects`, `alias_name`, `required_language_features`, ...)
/// or needs a host callback (volatility, evaluators).
///
/// # Examples
///
/// ```
/// use googlesql::{ColumnType, FunctionDef, FunctionKind, FunctionOptions};
///
/// // `my_sum(DISTINCT x ORDER BY y)` and `my_sum(x) OVER (...)`.
/// let my_sum = FunctionDef::aggregate("my_sum", [ColumnType::Int64], ColumnType::Int64)
///     .with_options(
///         FunctionOptions::new()
///             .with_supports_over_clause(true)
///             .with_supports_order_by(true),
///     );
/// // `my_rank() OVER (...)`; an analytic function always supports `OVER`.
/// let my_rank = FunctionDef::scalar("my_rank", [] as [ColumnType; 0], ColumnType::Int64)
///     .with_kind(FunctionKind::Analytic);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors GoogleSQL's FunctionOptions, one flag per call-site construct"
)]
pub struct FunctionOptions {
    /// Whether the function may be called with an `OVER` clause. Required (and
    /// implied) for [`FunctionKind::Analytic`]; invalid for
    /// [`FunctionKind::Scalar`], which analysis rejects with
    /// [`Error::Protocol`]. Default `false`.
    pub supports_over_clause: bool,
    /// Whether the `OVER` clause may carry a window frame
    /// (`ROWS BETWEEN ... AND ...`). Default `false`.
    pub supports_window_framing: bool,
    /// Whether the call may use `DISTINCT` (`f(DISTINCT x)`). Default `true`.
    pub supports_distinct_modifier: bool,
    /// Whether the call may use `IGNORE NULLS` / `RESPECT NULLS`. Default `false`.
    pub supports_null_handling_modifier: bool,
    /// Whether the call may use `LIMIT` in its arguments (`f(x LIMIT 1)`).
    /// Default `false`.
    pub supports_limit: bool,
    /// Whether the call may use `ORDER BY` in its arguments
    /// (`f(x ORDER BY y)`). Default `false`.
    pub supports_order_by: bool,
    /// Whether the call may use `HAVING MAX|MIN` in its arguments
    /// (`f(x HAVING MAX y)`). Default `true`.
    pub supports_having_modifier: bool,
    /// Whether the call may use a `WHERE` modifier (`f(x WHERE cond)`).
    /// Default `true`.
    pub supports_where_modifier: bool,
    /// Whether the call may use a `GROUP BY` modifier. Default `true`.
    pub supports_group_by_modifier: bool,
    /// Whether the function may be called as `SAFE.f(...)`. Default `true`.
    pub supports_safe_error_mode: bool,
    /// Whether a "no matching signature" error omits the function's supported
    /// signatures. Default `false`.
    pub hide_supported_signatures: bool,
    /// The function name `GoogleSQL` uses in its error messages instead of the
    /// registered name, or `None` to use the registered name. Default `None`.
    pub sql_name: Option<String>,
    /// Whether the `OVER` clause may or must have `ORDER BY`. Default
    /// [`Unsupported`](WindowOrderSupport::Unsupported).
    ///
    /// The ABI has no way to set this on a `FunctionOptions`, so a function that
    /// sets it is built through a serialized `FunctionProto` instead. That message
    /// cannot express the other defaults being changed, so combining it with
    /// `supports_distinct_modifier`, `supports_where_modifier` or
    /// `supports_group_by_modifier` set to `false`, or with
    /// `hide_supported_signatures`, is rejected with [`Error::Protocol`], as is a
    /// function that does not support `OVER`.
    pub window_ordering_support: WindowOrderSupport,
}

impl Default for FunctionOptions {
    fn default() -> Self {
        Self {
            supports_over_clause: false,
            supports_window_framing: false,
            supports_distinct_modifier: true,
            supports_null_handling_modifier: false,
            supports_limit: false,
            supports_order_by: false,
            supports_having_modifier: true,
            supports_where_modifier: true,
            supports_group_by_modifier: true,
            supports_safe_error_mode: true,
            hide_supported_signatures: false,
            sql_name: None,
            window_ordering_support: WindowOrderSupport::Unsupported,
        }
    }
}

impl FunctionOptions {
    /// The default options (see each field for its default).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets [`supports_over_clause`](Self::supports_over_clause).
    #[must_use]
    pub const fn with_supports_over_clause(mut self, value: bool) -> Self {
        self.supports_over_clause = value;
        self
    }

    /// Sets [`supports_window_framing`](Self::supports_window_framing).
    #[must_use]
    pub const fn with_supports_window_framing(mut self, value: bool) -> Self {
        self.supports_window_framing = value;
        self
    }

    /// Sets [`supports_distinct_modifier`](Self::supports_distinct_modifier).
    #[must_use]
    pub const fn with_supports_distinct_modifier(mut self, value: bool) -> Self {
        self.supports_distinct_modifier = value;
        self
    }

    /// Sets [`supports_null_handling_modifier`](Self::supports_null_handling_modifier).
    #[must_use]
    pub const fn with_supports_null_handling_modifier(mut self, value: bool) -> Self {
        self.supports_null_handling_modifier = value;
        self
    }

    /// Sets [`supports_limit`](Self::supports_limit).
    #[must_use]
    pub const fn with_supports_limit(mut self, value: bool) -> Self {
        self.supports_limit = value;
        self
    }

    /// Sets [`supports_order_by`](Self::supports_order_by).
    #[must_use]
    pub const fn with_supports_order_by(mut self, value: bool) -> Self {
        self.supports_order_by = value;
        self
    }

    /// Sets [`supports_having_modifier`](Self::supports_having_modifier).
    #[must_use]
    pub const fn with_supports_having_modifier(mut self, value: bool) -> Self {
        self.supports_having_modifier = value;
        self
    }

    /// Sets [`supports_where_modifier`](Self::supports_where_modifier).
    #[must_use]
    pub const fn with_supports_where_modifier(mut self, value: bool) -> Self {
        self.supports_where_modifier = value;
        self
    }

    /// Sets [`supports_group_by_modifier`](Self::supports_group_by_modifier).
    #[must_use]
    pub const fn with_supports_group_by_modifier(mut self, value: bool) -> Self {
        self.supports_group_by_modifier = value;
        self
    }

    /// Sets [`supports_safe_error_mode`](Self::supports_safe_error_mode).
    #[must_use]
    pub const fn with_supports_safe_error_mode(mut self, value: bool) -> Self {
        self.supports_safe_error_mode = value;
        self
    }

    /// Sets [`hide_supported_signatures`](Self::hide_supported_signatures).
    #[must_use]
    pub const fn with_hide_supported_signatures(mut self, value: bool) -> Self {
        self.hide_supported_signatures = value;
        self
    }

    /// Sets [`sql_name`](Self::sql_name).
    #[must_use]
    pub fn with_sql_name(mut self, name: impl Into<String>) -> Self {
        self.sql_name = Some(name.into());
        self
    }

    /// Sets [`window_ordering_support`](Self::window_ordering_support).
    #[must_use]
    pub const fn with_window_ordering_support(mut self, value: WindowOrderSupport) -> Self {
        self.window_ordering_support = value;
        self
    }

    /// The `FunctionOptionsProto` of a function with a
    /// [`window_ordering_support`](Self::window_ordering_support). Every field it
    /// can hold is sent explicitly; the options it cannot hold must be at their
    /// defaults, or this is an [`Error::Protocol`].
    fn encode_proto(&self, name: &str, kind: FunctionKind) -> Result<Vec<u8>, Error> {
        let over = self.supports_over_clause || kind == FunctionKind::Analytic;
        if !over {
            return Err(Error::Protocol(format!(
                "function `{name}` sets window_ordering_support but does not support OVER"
            )));
        }
        let unrepresentable = [
            (
                "supports_distinct_modifier",
                !self.supports_distinct_modifier,
            ),
            ("supports_where_modifier", !self.supports_where_modifier),
            (
                "supports_group_by_modifier",
                !self.supports_group_by_modifier,
            ),
            ("hide_supported_signatures", self.hide_supported_signatures),
        ];
        if let Some((option, _)) = unrepresentable.iter().find(|(_, changed)| *changed) {
            return Err(Error::Protocol(format!(
                "function `{name}` combines window_ordering_support with a non-default {option}, which that carrier cannot express"
            )));
        }
        let mut proto = Vec::new();
        let flags = [
            (FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_OVER_CLAUSE, over),
            (
                FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_WINDOW_FRAMING,
                self.supports_window_framing,
            ),
            (FIELD_FUNCTION_OPTIONS_PROTO_ARGUMENTS_ARE_COERCIBLE, true),
            (
                FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_ORDER_BY,
                self.supports_order_by,
            ),
            (
                FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_LIMIT,
                self.supports_limit,
            ),
            (
                FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_NULL_HANDLING_MODIFIER,
                self.supports_null_handling_modifier,
            ),
            (
                FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_SAFE_ERROR_MODE,
                self.supports_safe_error_mode,
            ),
            (
                FIELD_FUNCTION_OPTIONS_PROTO_SUPPORTS_HAVING_MODIFIER,
                self.supports_having_modifier,
            ),
        ];
        for (field, value) in flags {
            pb::append_bool(&mut proto, field, value);
        }
        pb::append_int32(
            &mut proto,
            FIELD_FUNCTION_OPTIONS_PROTO_WINDOW_ORDERING_SUPPORT,
            self.window_ordering_support.proto_value(),
        );
        if let Some(sql_name) = &self.sql_name {
            pb::append_string(&mut proto, FIELD_FUNCTION_OPTIONS_PROTO_SQL_NAME, sql_name);
        }
        Ok(proto)
    }

    /// The wire `FunctionOptions` message. Every flag is sent explicitly: the
    /// host-side message defaults differ from an absent field's value (an absent
    /// `supports_distinct_modifier` reads as `true`).
    fn encode(&self, kind: FunctionKind) -> Vec<u8> {
        let mut req = Vec::new();
        // An analytic function must support OVER (the guest aborts otherwise).
        let over = self.supports_over_clause || kind == FunctionKind::Analytic;
        let flags = [
            (
                FUNCTION_OPTIONS_HIDE_SUPPORTED_SIGNATURES,
                self.hide_supported_signatures,
            ),
            (
                FUNCTION_OPTIONS_SUPPORTS_DISTINCT_MODIFIER,
                self.supports_distinct_modifier,
            ),
            (
                FUNCTION_OPTIONS_SUPPORTS_GROUP_BY_MODIFIER,
                self.supports_group_by_modifier,
            ),
            (
                FUNCTION_OPTIONS_SUPPORTS_HAVING_MODIFIER,
                self.supports_having_modifier,
            ),
            (FUNCTION_OPTIONS_SUPPORTS_LIMIT, self.supports_limit),
            (
                FUNCTION_OPTIONS_SUPPORTS_NULL_HANDLING_MODIFIER,
                self.supports_null_handling_modifier,
            ),
            (FUNCTION_OPTIONS_SUPPORTS_ORDER_BY, self.supports_order_by),
            (FUNCTION_OPTIONS_SUPPORTS_OVER_CLAUSE, over),
            (
                FUNCTION_OPTIONS_SUPPORTS_SAFE_ERROR_MODE,
                self.supports_safe_error_mode,
            ),
            (
                FUNCTION_OPTIONS_SUPPORTS_WHERE_MODIFIER,
                self.supports_where_modifier,
            ),
            (
                FUNCTION_OPTIONS_SUPPORTS_WINDOW_FRAMING,
                self.supports_window_framing,
            ),
        ];
        for (field, value) in flags {
            pb::append_bool(&mut req, field, value);
        }
        if let Some(name) = &self.sql_name {
            pb::append_string(&mut req, FUNCTION_OPTIONS_SQL_NAME, name);
        }
        req
    }
}

/// A category of statement the analyzer may be restricted to accept, selected
/// with [`Module::set_supported_statement_kinds`].
///
/// By default the analyzer resolves every kind. Restricting to a set is useful
/// for validation, e.g. allowing only [`Query`](Self::Query) to reject any DML
/// or DDL a caller must not run.
///
/// Marked `#[non_exhaustive]` because `GoogleSQL` has more statement kinds than
/// are modelled here; adding a variant later must not break callers that match
/// on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StatementKind {
    /// A query statement (`SELECT`).
    Query,
    /// An `INSERT` statement.
    Insert,
    /// An `UPDATE` statement.
    Update,
    /// A `DELETE` statement.
    Delete,
    /// A `MERGE` statement.
    Merge,
    /// A `CREATE TABLE` statement.
    CreateTable,
    /// A `CREATE TABLE ... AS SELECT` statement.
    CreateTableAsSelect,
    /// A `CREATE VIEW` statement.
    CreateView,
    /// A `CREATE MATERIALIZED VIEW` statement.
    CreateMaterializedView,
    /// A `CREATE EXTERNAL TABLE` statement.
    CreateExternalTable,
    /// A `CREATE FUNCTION` statement.
    CreateFunction,
    /// A `CREATE ROW ACCESS POLICY` statement.
    CreateRowAccessPolicy,
}

impl StatementKind {
    /// The `ResolvedNodeKind` wire value passed to `AddSupportedStatementKind`.
    const fn node_kind(self) -> i32 {
        match self {
            Self::Query => NODE_KIND_QUERY_STMT,
            Self::Insert => NODE_KIND_INSERT_STMT,
            Self::Update => NODE_KIND_UPDATE_STMT,
            Self::Delete => NODE_KIND_DELETE_STMT,
            Self::Merge => NODE_KIND_MERGE_STMT,
            Self::CreateTable => NODE_KIND_CREATE_TABLE_STMT,
            Self::CreateTableAsSelect => NODE_KIND_CREATE_TABLE_AS_SELECT_STMT,
            Self::CreateView => NODE_KIND_CREATE_VIEW_STMT,
            Self::CreateMaterializedView => NODE_KIND_CREATE_MATERIALIZED_VIEW_STMT,
            Self::CreateExternalTable => NODE_KIND_CREATE_EXTERNAL_TABLE_STMT,
            Self::CreateFunction => NODE_KIND_CREATE_FUNCTION_STMT,
            Self::CreateRowAccessPolicy => NODE_KIND_CREATE_ROW_ACCESS_POLICY_STMT,
        }
    }
}

/// A `GoogleSQL` language feature that can be turned off with
/// [`Module::disable_language_features`].
///
/// The analyzer enables the maximum feature set by default, so every feature
/// here is normally on. Disabling one lets a caller enforce a stricter dialect
/// subset — e.g. disabling [`Qualify`](Self::Qualify) rejects the `QUALIFY`
/// clause, or [`AnalyticFunctions`](Self::AnalyticFunctions) rejects window
/// functions.
///
/// Marked `#[non_exhaustive]` because `GoogleSQL` has many more features than are
/// modelled here; adding a variant later must not break callers that match on
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LanguageFeature {
    /// Analytic (window) functions, i.e. calls with an `OVER` clause.
    AnalyticFunctions,
    /// The `TABLESAMPLE` clause.
    Tablesample,
    /// The `NUMERIC` type.
    NumericType,
    /// The `GEOGRAPHY` type.
    Geography,
    /// Named arguments in function calls (`f(name => value)`).
    NamedArguments,
    /// The `JSON` type.
    JsonType,
    /// The `INTERVAL` type.
    IntervalType,
    /// The `QUALIFY` clause.
    Qualify,
}

impl LanguageFeature {
    /// The `LanguageFeature` wire value passed to `DisableLanguageFeature`.
    const fn feature_id(self) -> i32 {
        match self {
            Self::AnalyticFunctions => FEATURE_ANALYTIC_FUNCTIONS,
            Self::Tablesample => FEATURE_TABLESAMPLE,
            Self::NumericType => FEATURE_NUMERIC_TYPE,
            Self::Geography => FEATURE_GEOGRAPHY,
            Self::NamedArguments => FEATURE_NAMED_ARGUMENTS,
            Self::JsonType => FEATURE_JSON_TYPE,
            Self::IntervalType => FEATURE_INTERVAL_TYPE,
            Self::Qualify => FEATURE_QUALIFY,
        }
    }
}

/// A named constant registered into the catalog before analysis.
///
/// Registering it lets the bare name resolve as an expression yielding the
/// constant's value and type, e.g. `SELECT my_const`.
#[derive(Debug, Clone)]
pub struct ConstantDef {
    /// The constant name as referenced in SQL.
    pub name: String,
    /// The constant's value, which also determines its type.
    pub value: ConstantValue,
}

/// The value (and thus type) of a registered [`ConstantDef`].
///
/// Marked `#[non_exhaustive]` because `GoogleSQL` has more value types than the
/// scalars modeled here.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ConstantValue {
    /// An `INT64` constant.
    Int64(i64),
    /// A `DOUBLE` constant.
    Double(f64),
    /// A `BOOL` constant.
    Bool(bool),
    /// A `STRING` constant.
    String(String),
}

/// A typed query parameter declared for the analysis.
///
/// Declaring `@id` as `INT64` lets `SELECT @id` resolve to a known type and
/// type-checks every use of the parameter against it. Without any declaration a
/// `@param` still resolves (its type is inferred from context).
///
/// Declaring any parameter switches the analysis to strict mode: every other
/// `@param` in the query must then be declared too, or analysis fails. So either
/// declare no parameters (all inferred) or declare all of them.
#[derive(Debug, Clone)]
pub struct QueryParameter {
    /// The parameter name, without the leading `@`.
    pub name: String,
    /// The parameter's type.
    pub ty: ColumnType,
}

/// An argument accepted by a table-valued function (see [`TvfDef::arguments`]).
///
/// Marked `#[non_exhaustive]` because `GoogleSQL` supports more argument kinds
/// (e.g. model or connection arguments) than are modelled here; adding a variant
/// later must not break callers that match on it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum TvfArgument {
    /// A scalar argument of the given type, e.g. `my_tvf(5)` for
    /// `Scalar(ColumnType::Int64)`.
    Scalar(ColumnType),
    /// A relation (table) argument accepting any input schema, e.g.
    /// `my_tvf(TABLE t)` for any table `t`.
    AnyRelation,
    /// A relation (table) argument whose input must provide exactly these
    /// columns (extra columns are not allowed), e.g. a table matching
    /// `(a INT64)`.
    Relation(Vec<ColumnDef>),
}

/// A user-defined table-valued function (TVF) with a fixed output schema,
/// registered into the catalog before analysis.
///
/// Registering it lets a call such as `SELECT * FROM my_tvf(5)` resolve,
/// type-checking each argument against [`arguments`](Self::arguments) and
/// yielding the declared output columns. The output schema is fixed: it does
/// not depend on the argument values.
///
/// Marked `#[non_exhaustive]` so new options can be added without breaking
/// callers; build it with [`TvfDef::new`] and the `with_*` methods.
///
/// ```
/// use googlesql::{
///     ArgumentCardinality, ArgumentOptions, ColumnDef, ColumnType, DefaultValue, TvfArgument,
///     TvfDef,
/// };
///
/// // recent_users(n INT64 [, days INT64 DEFAULT 7])
/// let recent_users = TvfDef::new(
///     "recent_users",
///     [ColumnDef { name: "id".to_string(), ty: ColumnType::Int64 }],
/// )
/// .with_arguments([
///     TvfArgument::Scalar(ColumnType::Int64),
///     TvfArgument::Scalar(ColumnType::Int64),
/// ])
/// .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Optional])
/// .with_argument_options([
///     ArgumentOptions::default(),
///     ArgumentOptions {
///         name: Some("days".to_string()),
///         default: Some(DefaultValue::Int64(7)),
///         ..ArgumentOptions::default()
///     },
/// ]);
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TvfDef {
    /// The function name as called in SQL.
    pub name: String,
    /// The arguments, in order; each call argument is checked against these.
    /// Empty for a function called as `my_tvf()`. Set it with
    /// [`with_arguments`](Self::with_arguments).
    pub arguments: Vec<TvfArgument>,
    /// The columns the function outputs, in order; each becomes a column of the
    /// relation the call produces.
    pub columns: Vec<ColumnDef>,
    /// The cardinality of each argument; empty means every argument is required.
    /// Set it with [`with_cardinalities`](Self::with_cardinalities).
    pub cardinalities: Vec<ArgumentCardinality>,
    /// The name and default of each argument; empty means none has either. Set it
    /// with [`with_argument_options`](Self::with_argument_options).
    pub argument_options: Vec<ArgumentOptions>,
}

impl TvfDef {
    /// A TVF named `name` outputting `columns`, with no arguments yet; add them
    /// with [`with_arguments`](Self::with_arguments).
    #[must_use]
    pub fn new(name: impl Into<String>, columns: impl IntoIterator<Item = ColumnDef>) -> Self {
        Self {
            name: name.into(),
            arguments: Vec::new(),
            columns: columns.into_iter().collect(),
            cardinalities: Vec::new(),
            argument_options: Vec::new(),
        }
    }

    /// Sets the arguments, in order.
    #[must_use]
    pub fn with_arguments(mut self, arguments: impl IntoIterator<Item = TvfArgument>) -> Self {
        self.arguments = arguments.into_iter().collect();
        self
    }

    /// Sets how often each argument may occur, one entry per argument in order. A
    /// length other than the argument count is rejected when the catalog is
    /// registered, as is [`Repeated`](ArgumentCardinality::Repeated) on a relation
    /// argument and [`Optional`](ArgumentCardinality::Optional) on a
    /// [`TvfArgument::Relation`] (see the README's Limitations).
    #[must_use]
    pub fn with_cardinalities(
        mut self,
        cardinalities: impl IntoIterator<Item = ArgumentCardinality>,
    ) -> Self {
        self.cardinalities = cardinalities.into_iter().collect();
        self
    }

    /// Sets the name and default of each argument, one entry per argument in
    /// order. A length other than the argument count is rejected when the catalog
    /// is registered. A relation argument cannot have a default. A
    /// [`TvfArgument::Relation`] can be named only when it is required.
    #[must_use]
    pub fn with_argument_options(
        mut self,
        options: impl IntoIterator<Item = ArgumentOptions>,
    ) -> Self {
        self.argument_options = options.into_iter().collect();
        self
    }
}

/// A user-defined stored procedure, registered into the catalog before
/// analysis.
///
/// Registering it lets a `CALL my_proc(1)` statement resolve, type-checking each
/// call argument against the [`signature`](Self::signature). A procedure has no
/// expression result — it is invoked by `CALL`, not referenced in a query.
///
/// The signature's argument types, cardinalities (optional / repeated) and
/// template types are enforced. Its **return type is ignored** (a procedure
/// returns nothing). `CALL` also ignores argument names, named-only kinds and
/// default values, so a signature that sets
/// [`argument_options`](SignatureDef::argument_options) or
/// [`options`](SignatureDef::options) is rejected with [`Error::Protocol`] when
/// the catalog is registered, instead of being silently dropped.
///
/// Marked `#[non_exhaustive]` so new options can be added without breaking
/// callers; build it with [`ProcedureDef::new`] and
/// [`with_signature`](Self::with_signature).
///
/// ```
/// use googlesql::{ArgumentCardinality, ColumnType, ProcedureDef, SignatureDef};
///
/// // CALL my_proc(id INT64 [, note STRING])
/// let my_proc = ProcedureDef::new("my_proc").with_signature(
///     SignatureDef::new([ColumnType::Int64, ColumnType::String], ColumnType::Int64)
///         .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Optional]),
/// );
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ProcedureDef {
    /// The procedure name as invoked by `CALL`.
    pub name: String,
    /// The argument list each `CALL` is checked against. Defaults to no
    /// arguments (`CALL my_proc()`). Set it with
    /// [`with_signature`](Self::with_signature).
    pub signature: SignatureDef,
}

impl ProcedureDef {
    /// A procedure named `name` taking no arguments; give it arguments with
    /// [`with_signature`](Self::with_signature).
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            signature: SignatureDef::new(Vec::<ColumnType>::new(), ColumnType::Int64),
        }
    }

    /// Sets the argument list. Only its arguments and cardinalities matter; see
    /// the type docs for what is ignored or rejected.
    #[must_use]
    pub fn with_signature(mut self, signature: SignatureDef) -> Self {
        self.signature = signature;
        self
    }
}

/// A single value of a user-defined [`EnumDef`]: its name and integer number.
#[derive(Debug, Clone)]
pub struct EnumValue {
    /// The value name as referenced in SQL (e.g. `'RED'` in `CAST('RED' AS Color)`).
    pub name: String,
    /// The value's integer number.
    pub number: i32,
}

/// A user-defined enum type registered into the catalog before analysis.
///
/// Registering it makes [`name`](Self::name) usable wherever a type name is
/// expected (e.g. `CAST(x AS Color)`); casting a string literal to the enum
/// resolves only against the declared [`values`](Self::values). Internally the
/// enum is materialized as a protobuf `EnumDescriptor` built into a descriptor
/// pool, mirroring how `GoogleSQL` represents enum types.
#[derive(Debug, Clone)]
pub struct EnumDef {
    /// The enum type name as referenced in SQL.
    pub name: String,
    /// The enum's values.
    pub values: Vec<EnumValue>,
}

/// A user-defined named type registered into the catalog before analysis.
///
/// Registering it makes the name usable wherever a type name is expected, e.g.
/// `CAST(x AS my_type)` or a typed `NULL`. The name resolves to its underlying
/// [`ty`](Self::ty); it is an alias, so the resolved type is the underlying type
/// (a `NamedType` mapping `point` to `STRUCT<x FLOAT64, y FLOAT64>` resolves to
/// that struct).
#[derive(Debug, Clone)]
pub struct NamedType {
    /// The type name as referenced in SQL.
    pub name: String,
    /// The underlying type the name resolves to.
    pub ty: ColumnType,
}

/// A user-defined property graph registered into the catalog before analysis.
///
/// Registering it lets a graph query resolve against it, e.g.
/// `GRAPH people MATCH (n:Person) RETURN n.name`. A property graph is a set of
/// node (vertex) tables and edge tables, each backed by an input table schema
/// and exposing typed properties grouped under labels.
#[derive(Debug, Clone)]
pub struct PropertyGraphDef {
    /// The graph name, as referenced by `GRAPH <name>`.
    pub name: String,
    /// The node (vertex) tables that make up the graph.
    pub node_tables: Vec<GraphNodeTableDef>,
    /// The edge tables connecting node tables, each carrying a source and a
    /// destination reference into a [`node_tables`](Self::node_tables) entry.
    pub edge_tables: Vec<GraphEdgeTableDef>,
}

/// An edge table within a [`PropertyGraphDef`], connecting a source node to a
/// destination node.
///
/// Like a [`GraphNodeTableDef`] it is backed by an inline input schema and
/// exposes properties through labels, and additionally carries a
/// [`source`](Self::source) and [`destination`](Self::destination) reference
/// pinning each edge to the nodes it connects.
#[derive(Debug, Clone)]
pub struct GraphEdgeTableDef {
    /// The element table name, as referenced by a graph pattern.
    pub name: String,
    /// The input table schema backing the edge table.
    pub columns: Vec<ColumnDef>,
    /// Indices into [`columns`](Self::columns) forming each edge's key.
    pub key_columns: Vec<u32>,
    /// The labels exposed by the edge table, each declaring a set of properties.
    ///
    /// A property name must be declared at most once across the edge table's
    /// labels; `GoogleSQL` rejects a graph that declares the same property twice.
    pub labels: Vec<GraphLabelDef>,
    /// The source (tail) node the edge starts from.
    pub source: GraphNodeReferenceDef,
    /// The destination (head) node the edge points to.
    pub destination: GraphNodeReferenceDef,
}

/// A reference from a [`GraphEdgeTableDef`] to one of its graph's node tables,
/// pinning an edge endpoint to a node by matching columns.
///
/// The edge's [`edge_columns`](Self::edge_columns) (indices into the edge
/// table's input schema) are matched against the referenced node table's
/// [`node_columns`](Self::node_columns) (indices into that node table's input
/// schema), the way a foreign key matches a primary key.
#[derive(Debug, Clone)]
pub struct GraphNodeReferenceDef {
    /// The name of a node table in the same [`PropertyGraphDef`].
    pub node_table: String,
    /// Indices into the edge table's input columns forming the endpoint key.
    pub edge_columns: Vec<u32>,
    /// Indices into the referenced node table's input columns matched against
    /// [`edge_columns`](Self::edge_columns).
    pub node_columns: Vec<u32>,
}

/// A node (vertex) table within a [`PropertyGraphDef`].
///
/// Backed by an inline input schema ([`columns`](Self::columns)); each node's
/// identity is its [`key_columns`](Self::key_columns), and its properties are
/// exposed through [`labels`](Self::labels).
#[derive(Debug, Clone)]
pub struct GraphNodeTableDef {
    /// The element table name, as referenced by a graph pattern.
    pub name: String,
    /// The input table schema backing the node table; property value
    /// expressions ([`GraphPropertyDef::value_sql`]) are evaluated over these
    /// columns.
    pub columns: Vec<ColumnDef>,
    /// Indices into [`columns`](Self::columns) forming each node's key.
    pub key_columns: Vec<u32>,
    /// The labels exposed by the node table, each declaring a set of properties.
    ///
    /// A property name must be declared at most once across the node table's
    /// labels; `GoogleSQL` rejects a graph that declares the same property twice.
    pub labels: Vec<GraphLabelDef>,
}

/// A label exposed by a [`GraphNodeTableDef`], grouping a set of properties.
///
/// A graph pattern selects elements by label, e.g. the `Person` in
/// `MATCH (n:Person)`.
#[derive(Debug, Clone)]
pub struct GraphLabelDef {
    /// The label name, as used in a graph pattern (`(n:Person)`).
    pub name: String,
    /// The properties elements carrying this label expose.
    pub properties: Vec<GraphPropertyDef>,
}

/// A property exposed under a [`GraphLabelDef`].
///
/// A property has a [`name`](Self::name) and [`ty`](Self::ty); its value is the
/// SQL expression [`value_sql`](Self::value_sql) evaluated over the owning node
/// table's input [`columns`](GraphNodeTableDef::columns) — e.g. a property
/// `name STRING` with `value_sql: "full_name"`.
#[derive(Debug, Clone)]
pub struct GraphPropertyDef {
    /// The property name, as accessed by `element.name`.
    pub name: String,
    /// The property type.
    pub ty: ColumnType,
    /// The SQL expression, over the node table's input columns, giving the value.
    pub value_sql: String,
}

/// The declarations made visible to the analyzer for a query.
///
/// Bundles the [`tables`](Self::tables), [`functions`](Self::functions),
/// [`constants`](Self::constants), [`parameters`](Self::parameters),
/// [`table_functions`](Self::table_functions), [`procedures`](Self::procedures),
/// [`connections`](Self::connections), [`types`](Self::types), and nested
/// [`catalogs`](Self::catalogs) a query may reference, passed to the `*_in`
/// analysis entry points. The table-only entry points (e.g.
/// [`Module::analyze_output_columns`]) are equivalent to a `Catalog` with only
/// tables.
///
/// # Names
///
/// Within one catalog (and separately within each sub-catalog) a name may be
/// declared only once per namespace, compared case-insensitively (ASCII case
/// only, as in the guest); a repeat is rejected with [`Error::Protocol`] naming
/// the entry before any guest call, since the guest would otherwise abort and
/// poison the [`Module`]. The namespaces are:
///
/// - tables and property graphs (shared: a table and a graph cannot both be `t`);
/// - named types and enums (shared);
/// - functions (which at the top level also must not be builtin names, see
///   [`FunctionDef`]), constants, table functions, procedures, connections and
///   sub-catalogs, one namespace each;
/// - graph labels, one namespace per property graph, shared by its node and edge
///   tables (the same label cannot be declared on two element tables).
///
/// The same name may appear across namespaces (a table, a constant and a
/// function `t` coexist) and in different sub-catalogs. Unlike functions, none of
/// these entries collide with builtin names (a table may be called `count`).
///
/// Not checked, because the guest does not abort on them: repeated column names
/// (an ordinary analysis error), property names and graph element table names, and
/// two enums sharing a value name (an `Error::Protocol` from the descriptor pool).
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    /// User-defined tables.
    pub tables: Vec<TableDef>,
    /// User-defined functions. Names must be unique (case-insensitively) and,
    /// at the top level, must not be builtin function names; see [`FunctionDef`].
    pub functions: Vec<FunctionDef>,
    /// User-defined named constants.
    pub constants: Vec<ConstantDef>,
    /// Typed query parameters (`@name`).
    ///
    /// Only honored on the top-level catalog: parameters are an analysis-wide
    /// setting, not a namespaced declaration, so any set on a nested
    /// [`NamedCatalog`] are ignored.
    pub parameters: Vec<QueryParameter>,
    /// User-defined table-valued functions.
    pub table_functions: Vec<TvfDef>,
    /// Nested sub-catalogs, each a named namespace whose declarations resolve
    /// only under its qualified name (e.g. `dataset.table`).
    pub catalogs: Vec<NamedCatalog>,
    /// User-defined stored procedures, invoked by `CALL`.
    pub procedures: Vec<ProcedureDef>,
    /// User-defined external connections, by name. Registering a connection lets
    /// a statement that references it resolve, e.g.
    /// `CREATE EXTERNAL TABLE ... WITH CONNECTION my_conn`.
    pub connections: Vec<String>,
    /// User-defined named types, usable wherever a type name is expected (e.g.
    /// `CAST(x AS my_type)`).
    pub types: Vec<NamedType>,
    /// User-defined enum types, usable wherever a type name is expected (e.g.
    /// `CAST(x AS Color)`).
    pub enums: Vec<EnumDef>,
    /// Serialized `FileDescriptorProto`s describing protobuf message and enum
    /// types. Each entry is the wire encoding of a single `FileDescriptorProto`
    /// (e.g. from `protoc --descriptor_set_out` or a protobuf library); they are
    /// built into a shared descriptor pool so a [`ColumnType::Proto`] can resolve
    /// its message by full name.
    ///
    /// Only honored on the top-level catalog, like [`parameters`](Self::parameters).
    pub proto_files: Vec<Vec<u8>>,
    /// User-defined property graphs, resolvable by a graph query (e.g.
    /// `GRAPH people MATCH (n:Person) RETURN n.name`).
    pub property_graphs: Vec<PropertyGraphDef>,
    /// Named columns made resolvable by name in the analyzed SQL, without
    /// belonging to any table.
    ///
    /// Each entry adds a column that an expression or statement may reference by
    /// its bare name (e.g. an `enabled` [`ColumnType::Bool`] column lets
    /// [`Module::analyze_expression_in`] resolve `NOT enabled`). This models the
    /// row an expression is evaluated against, such as a generated column,
    /// `CHECK` constraint, or computed default. Like [`parameters`](Self::parameters),
    /// they are an analysis-wide setting honored only on the top-level catalog.
    pub expression_columns: Vec<ColumnDef>,
}

/// A property graph's declared properties: lower-cased name -> (type, declaration handle).
type PropertyDeclarations = HashMap<String, (ColumnType, u64)>;

/// The names claimed so far in one namespace of the guest, compared
/// case-insensitively (ASCII only, as the guest does).
///
/// The guest's duplicate-name checks abort rather than returning a status, which
/// poisons the instance for good, so every collision has to be caught before
/// registration.
struct NameScope<'a> {
    /// Where the scope lives, for the error message (e.g. "the same catalog").
    place: &'a str,
    /// Lower-cased name -> kind of the entry that claimed it first.
    claimed: HashMap<String, &'static str>,
}

impl<'a> NameScope<'a> {
    fn new(place: &'a str) -> Self {
        Self {
            place,
            claimed: HashMap::new(),
        }
    }

    /// Claims `name` for an entry of `kind`, or says what it collides with.
    fn claim(&mut self, kind: &'static str, name: &str) -> Result<(), Error> {
        let Some(first) = self.claimed.insert(name.to_ascii_lowercase(), kind) else {
            return Ok(());
        };
        let place = self.place;
        Err(Error::Protocol(if first == kind {
            format!(
                "{kind} `{name}` is registered more than once in {place} \
                 (names are case-insensitive)"
            )
        } else {
            format!(
                "{kind} `{name}` collides with a {first} of the same name in {place} \
                 (names are case-insensitive)"
            )
        }))
    }

    fn claim_all<'n>(
        &mut self,
        kind: &'static str,
        names: impl IntoIterator<Item = &'n str>,
    ) -> Result<(), Error> {
        names
            .into_iter()
            .try_for_each(|name| self.claim(kind, name))
    }
}

/// Rejects argument options the engine would silently mishandle: a default on a
/// non-optional argument, or a named kind without a name.
fn validate_argument_options(
    index: usize,
    cardinality: ArgumentCardinality,
    options: &ArgumentOptions,
) -> Result<(), Error> {
    if options.default.is_some() && cardinality != ArgumentCardinality::Optional {
        return Err(Error::Protocol(format!(
            "argument {index} has a default value but is not optional"
        )));
    }
    if options.name.is_none() && options.named_kind != NamedArgumentKind::default() {
        return Err(Error::Protocol(format!(
            "argument {index} has a named kind but no name"
        )));
    }
    Ok(())
}

/// Rejects the TVF argument shapes that abort the guest (poisoning the module)
/// or that the crate cannot express, before any ABI call is made.
fn validate_tvf_argument(
    index: usize,
    argument: &TvfArgument,
    cardinality: ArgumentCardinality,
    options: &ArgumentOptions,
) -> Result<(), Error> {
    let why = match argument {
        TvfArgument::Scalar(_) => return Ok(()),
        _ if cardinality == ArgumentCardinality::Repeated => {
            "is a repeated relation, which upstream googlesql does not support \
             (its TVF constructor aborts the engine)"
        }
        _ if options.default.is_some() => "is a relation and cannot have a default value",
        TvfArgument::Relation(_) if cardinality == ArgumentCardinality::Optional => {
            "is a relation with a schema and cannot be optional yet: the bundled \
             googlesql-wasm drops the cardinality of such an argument \
             (https://github.com/hirosassa/googlesql-rs/issues/247)"
        }
        TvfArgument::AnyRelation | TvfArgument::Relation(_) => return Ok(()),
    };
    Err(Error::Protocol(format!(
        "table function argument {index} {why}"
    )))
}

/// Moves `handle` into `handles` so it outlives the analysis, returning its raw
/// pointer for the caller to reference.
fn keep_alive(handles: &mut Vec<Handle>, handle: Handle) -> u64 {
    let ptr = handle.ptr();
    handles.push(handle);
    ptr
}

/// Serializes the `FunctionArgumentTypeOptionsProto` of one carrier argument.
///
/// The engine wants `default_value_type` on a template argument (whose type the
/// default cannot be read from) and rejects it on a fixed one, so it is derived
/// from the default only for a template.
fn argument_options_proto(
    argument: &ArgumentType,
    cardinality: ArgumentCardinality,
    argument_options: &ArgumentOptions,
    relation_schema: Option<&[ColumnDef]>,
) -> Result<Vec<u8>, Error> {
    let mut options = Vec::new();
    pb::append_int32(
        &mut options,
        FIELD_ARGUMENT_OPTIONS_PROTO_CARDINALITY,
        cardinality.proto_value(),
    );
    if let Some(columns) = relation_schema {
        pb::append_bool(
            &mut options,
            FIELD_ARGUMENT_OPTIONS_PROTO_EXTRA_RELATION_COLUMNS_ALLOWED,
            false,
        );
        pb::append_submessage(
            &mut options,
            FIELD_ARGUMENT_OPTIONS_PROTO_RELATION_INPUT_SCHEMA,
            &tvf_relation_proto(columns)?,
        );
    }
    if let Some(name) = &argument_options.name {
        pb::append_string(
            &mut options,
            FIELD_ARGUMENT_OPTIONS_PROTO_ARGUMENT_NAME,
            name,
        );
        pb::append_int32(
            &mut options,
            FIELD_ARGUMENT_OPTIONS_PROTO_NAMED_ARGUMENT_KIND,
            argument_options.named_kind.proto_value(),
        );
    }
    if let Some(default) = &argument_options.default {
        pb::append_submessage(
            &mut options,
            FIELD_ARGUMENT_OPTIONS_PROTO_DEFAULT_VALUE,
            &default.value_proto()?,
        );
        if !matches!(argument, ArgumentType::Fixed(_)) {
            pb::append_submessage(
                &mut options,
                FIELD_ARGUMENT_OPTIONS_PROTO_DEFAULT_VALUE_TYPE,
                &default.column_type().type_proto()?,
            );
        }
    }
    Ok(options)
}

/// Serializes the `TVFRelationProto` of a relation input schema.
fn tvf_relation_proto(columns: &[ColumnDef]) -> Result<Vec<u8>, Error> {
    let mut relation = Vec::new();
    for column in columns {
        let mut column_proto = Vec::new();
        pb::append_string(
            &mut column_proto,
            FIELD_TVF_RELATION_COLUMN_PROTO_NAME,
            &column.name,
        );
        pb::append_submessage(
            &mut column_proto,
            FIELD_TVF_RELATION_COLUMN_PROTO_TYPE,
            &column.ty.type_proto()?,
        );
        pb::append_submessage(
            &mut relation,
            FIELD_TVF_RELATION_PROTO_COLUMN,
            &column_proto,
        );
    }
    Ok(relation)
}

/// Serializes a `FunctionProto` for a scalar function whose single argument is
/// `argument` with `cardinality` (and which returns `INT64`), the carrier that
/// `build_cardinality_argument_type` deserializes to obtain that argument.
fn carrier_function_proto(
    argument: &ArgumentType,
    cardinality: ArgumentCardinality,
    argument_options: &ArgumentOptions,
    relation_schema: Option<&[ColumnDef]>,
) -> Result<Vec<u8>, Error> {
    let options = argument_options_proto(argument, cardinality, argument_options, relation_schema)?;
    let mut argument_proto = Vec::new();
    match argument {
        ArgumentType::Fixed(ty) => {
            pb::append_int32(
                &mut argument_proto,
                FIELD_ARGUMENT_PROTO_KIND,
                ARG_KIND_FIXED_PROTO,
            );
            pb::append_submessage(
                &mut argument_proto,
                FIELD_ARGUMENT_PROTO_TYPE,
                &ty.type_proto()?,
            );
        }
        template => {
            let proto_kind = template
                .template_kind()?
                .and_then(|kind| kind.checked_sub(PROTO_KIND_OFFSET))
                .ok_or_else(|| {
                    Error::Protocol("template argument type has no signature kind".to_owned())
                })?;
            pb::append_int32(&mut argument_proto, FIELD_ARGUMENT_PROTO_KIND, proto_kind);
        }
    }
    pb::append_submessage(&mut argument_proto, FIELD_ARGUMENT_PROTO_OPTIONS, &options);
    if cardinality == ArgumentCardinality::Required {
        pb::append_int32(&mut argument_proto, FIELD_ARGUMENT_PROTO_NUM_OCCURRENCES, 1);
    }

    let mut return_type = Vec::new();
    pb::append_int32(
        &mut return_type,
        FIELD_ARGUMENT_PROTO_KIND,
        ARG_KIND_FIXED_PROTO,
    );
    pb::append_int32(&mut return_type, FIELD_ARGUMENT_PROTO_NUM_OCCURRENCES, 1);
    pb::append_submessage(
        &mut return_type,
        FIELD_ARGUMENT_PROTO_TYPE,
        &type_proto(TYPE_KIND_INT64),
    );

    let mut signature = Vec::new();
    pb::append_submessage(
        &mut signature,
        FIELD_SIGNATURE_PROTO_ARGUMENT,
        &argument_proto,
    );
    pb::append_submessage(
        &mut signature,
        FIELD_SIGNATURE_PROTO_RETURN_TYPE,
        &return_type,
    );
    let mut function_proto = Vec::new();
    pb::append_string(
        &mut function_proto,
        FIELD_FUNCTION_PROTO_NAME_PATH,
        "carrier",
    );
    pb::append_string(
        &mut function_proto,
        FIELD_FUNCTION_PROTO_GROUP,
        USER_FUNCTION_GROUP,
    );
    pb::append_int32(
        &mut function_proto,
        FIELD_FUNCTION_PROTO_MODE,
        FUNCTION_PROTO_MODE_SCALAR,
    );
    pb::append_submessage(
        &mut function_proto,
        FIELD_FUNCTION_PROTO_SIGNATURE,
        &signature,
    );
    Ok(function_proto)
}

/// A serialized `TypeProto` of the scalar `type_kind`.
fn type_proto(type_kind: i32) -> Vec<u8> {
    let mut proto = Vec::new();
    pb::append_int32(&mut proto, FIELD_TYPE_PROTO_KIND, type_kind);
    proto
}

/// Rejects the catalog names that would abort the guest, recursing into
/// sub-catalogs: a name registered twice in one namespace of one catalog and,
/// at the root (which receives the builtins), a function named like a builtin.
///
/// The guest keeps these namespaces apart, so a name may repeat across them
/// (a table and a constant `t` are fine):
///
/// - tables and property graphs share one (`table t` + `graph T` aborts);
/// - named types and enums share one;
/// - functions, constants, table functions, procedures, connections and
///   sub-catalogs each have their own;
/// - graph labels are one namespace per graph, shared by its node and edge
///   tables.
///
/// Unlike functions, none of the others collide with a builtin name, so only
/// duplicates matter for them (and for functions in sub-catalogs, which hold no
/// builtins). Names compare case-insensitively, as in `GoogleSQL`.
fn check_catalog_names(contents: &CatalogContents, is_root: bool) -> Result<(), Error> {
    const PLACE: &str = "the same catalog";

    let mut relations = NameScope::new(PLACE);
    relations.claim_all("table", contents.tables.iter().map(|t| t.name.as_str()))?;
    for graph in contents.property_graphs {
        relations.claim("property graph", &graph.name)?;
        check_graph_labels(graph)?;
    }

    let mut functions = NameScope::new(PLACE);
    for function in contents.functions {
        if is_root && is_builtin_function_name(&function.name) {
            return Err(Error::Protocol(format!(
                "function `{}` collides with a builtin function name; \
                 builtin names cannot be redefined",
                function.name
            )));
        }
        functions.claim("function", &function.name)?;
    }

    NameScope::new(PLACE).claim_all(
        "constant",
        contents.constants.iter().map(|c| c.name.as_str()),
    )?;
    NameScope::new(PLACE).claim_all(
        "table function",
        contents.table_functions.iter().map(|t| t.name.as_str()),
    )?;
    NameScope::new(PLACE).claim_all(
        "procedure",
        contents.procedures.iter().map(|p| p.name.as_str()),
    )?;
    NameScope::new(PLACE).claim_all(
        "connection",
        contents.connections.iter().map(String::as_str),
    )?;
    let mut types = NameScope::new(PLACE);
    types.claim_all("named type", contents.types.iter().map(|t| t.name.as_str()))?;
    types.claim_all("enum", contents.enums.iter().map(|e| e.name.as_str()))?;
    NameScope::new(PLACE).claim_all(
        "sub-catalog",
        contents.catalogs.iter().map(|c| c.name.as_str()),
    )?;

    for sub in contents.catalogs {
        check_catalog_names(&CatalogContents::of(&sub.catalog), false)?;
    }
    Ok(())
}

/// Rejects a graph label declared twice anywhere in `graph`: the guest adds every
/// label to one per-graph namespace, across node and edge tables alike, so a label
/// two tables would share aborts it. (Element table and property names are not
/// checked: repeating them does not abort.)
fn check_graph_labels(graph: &PropertyGraphDef) -> Result<(), Error> {
    let place = format!("property graph `{}`", graph.name);
    let mut labels = NameScope::new(&place);
    let node_labels = graph.node_tables.iter().flat_map(|n| &n.labels);
    let edge_labels = graph.edge_tables.iter().flat_map(|e| &e.labels);
    labels.claim_all(
        "graph label",
        node_labels.chain(edge_labels).map(|l| l.name.as_str()),
    )
}

/// A named nested catalog: a namespace whose declarations resolve only under
/// its name.
///
/// Registering a `NamedCatalog` called `ds` whose inner [`Catalog`] holds a
/// table `t` lets `SELECT * FROM ds.t` resolve, mirroring a `BigQuery`
/// `dataset.table`. The unqualified `t` stays unresolved: nesting does not
/// flatten the namespace. Sub-catalogs may nest arbitrarily deep (`a.b.t`).
///
/// Unlike the top-level catalog, a nested catalog does not receive `GoogleSQL`'s
/// builtin functions and types — it is a pure namespace for user declarations.
#[derive(Debug, Clone)]
pub struct NamedCatalog {
    /// The namespace name, as used to qualify references (the `ds` in `ds.t`).
    pub name: String,
    /// The declarations visible under [`name`](Self::name).
    pub catalog: Catalog,
}

/// Per-analysis toggles applied to the `AnalyzerOptions` before resolving.
///
/// Each entry point requests only what it needs so the others stay unaffected:
/// column pruning for [`Module::referenced_tables`], parse-location recording
/// for [`Module::resolved_tree`].
#[derive(Clone, Copy, Default)]
struct AnalysisOptions {
    /// Expose only the columns the query references on each table scan.
    prune_columns: bool,
    /// Record a source byte range on each resolved node.
    record_parse_locations: bool,
    /// Analyze in positional (`?`) parameter mode instead of the default named
    /// mode, so undeclared positional parameters get inferred types.
    positional_parameters: bool,
    /// Which analyzer entry point to invoke on the input string.
    target: AnalysisTarget,
}

/// Selects the analyzer entry point for a run: a full statement, a standalone
/// scalar expression, or a type name. The default is [`AnalysisTarget::Statement`],
/// so the raw zero-valued default never accidentally selects `AnalyzeExpression`
/// (`mid` 0).
#[derive(Clone, Copy, Default)]
enum AnalysisTarget {
    /// `AnalyzeStatement`: the input is a complete SQL statement.
    #[default]
    Statement,
    /// `AnalyzeExpression`: the input is a scalar expression, resolved to a
    /// single typed `ResolvedExpr`.
    Expression,
    /// `AnalyzeType`: the input is a type name, resolved to a `Type`.
    Type,
}

impl AnalysisTarget {
    /// The analyzer service method id (`SVC_ANALYZER`) this target invokes.
    const fn mid(self) -> i32 {
        match self {
            Self::Statement => MID_ANALYZE_STATEMENT,
            Self::Expression => MID_ANALYZE_EXPRESSION,
            Self::Type => MID_ANALYZE_TYPE,
        }
    }

    /// Whether the field-2 handle in the response is an owned `AnalyzerOutput`
    /// that must be freed. `AnalyzeStatement`/`AnalyzeExpression` return one;
    /// `AnalyzeType` returns a `Type` borrowed from the type factory (freed with
    /// it), so its handle must not be freed here.
    const fn frees_output(self) -> bool {
        match self {
            Self::Statement | Self::Expression => true,
            Self::Type => false,
        }
    }
}

/// One analyzer invocation threaded through the analysis pipeline: the configured
/// `AnalyzerOptions` handle, the `SVC_ANALYZER` method id selecting the entry
/// point, and whether its output handle is owned. Bundled so the shared helpers
/// carry a single value rather than the trio.
#[derive(Clone, Copy)]
struct AnalyzerCall {
    /// Handle to the configured `AnalyzerOptions`.
    options: u64,
    /// `SVC_ANALYZER` method id: e.g. `MID_ANALYZE_STATEMENT` or `MID_ANALYZE_TYPE`.
    mid: i32,
    /// Whether the response's field-2 handle is an owned `AnalyzerOutput` to free.
    frees_output: bool,
}

/// The catalog entries to register before an analysis, threaded together through
/// the pipeline so the table-only and [`Catalog`] entry points share one path.
#[derive(Clone, Copy)]
struct CatalogContents<'a> {
    tables: &'a [TableDef],
    functions: &'a [FunctionDef],
    constants: &'a [ConstantDef],
    parameters: &'a [QueryParameter],
    table_functions: &'a [TvfDef],
    catalogs: &'a [NamedCatalog],
    procedures: &'a [ProcedureDef],
    connections: &'a [String],
    types: &'a [NamedType],
    enums: &'a [EnumDef],
    proto_files: &'a [Vec<u8>],
    property_graphs: &'a [PropertyGraphDef],
    expression_columns: &'a [ColumnDef],
}

impl<'a> CatalogContents<'a> {
    /// Only tables, no functions, constants, parameters, or sub-catalogs (the
    /// table-only entry points).
    const fn tables_only(tables: &'a [TableDef]) -> Self {
        Self {
            tables,
            functions: &[],
            constants: &[],
            parameters: &[],
            table_functions: &[],
            catalogs: &[],
            procedures: &[],
            connections: &[],
            types: &[],
            enums: &[],
            proto_files: &[],
            property_graphs: &[],
            expression_columns: &[],
        }
    }

    /// Only in-scope expression columns, no tables or other declarations (the
    /// [`Module::analyze_expression_with_columns`] entry point).
    const fn expression_columns_only(expression_columns: &'a [ColumnDef]) -> Self {
        Self {
            tables: &[],
            functions: &[],
            constants: &[],
            parameters: &[],
            table_functions: &[],
            catalogs: &[],
            procedures: &[],
            connections: &[],
            types: &[],
            enums: &[],
            proto_files: &[],
            property_graphs: &[],
            expression_columns,
        }
    }

    /// Every kind of declaration made by a [`Catalog`].
    const fn of(catalog: &'a Catalog) -> Self {
        Self {
            tables: catalog.tables.as_slice(),
            functions: catalog.functions.as_slice(),
            constants: catalog.constants.as_slice(),
            parameters: catalog.parameters.as_slice(),
            table_functions: catalog.table_functions.as_slice(),
            catalogs: catalog.catalogs.as_slice(),
            procedures: catalog.procedures.as_slice(),
            connections: catalog.connections.as_slice(),
            types: catalog.types.as_slice(),
            enums: catalog.enums.as_slice(),
            proto_files: catalog.proto_files.as_slice(),
            property_graphs: catalog.property_graphs.as_slice(),
            expression_columns: catalog.expression_columns.as_slice(),
        }
    }
}

/// Wire-encodes an [`EnumDef`] as a `FileDescriptorProto` declaring a single
/// enum. Each file name is made unique per `index` so several enums can share
/// one descriptor pool without name collisions. The value number is encoded as
/// a sign-extended varint (protobuf's `int32`) so negative numbers round-trip.
fn encode_enum_fdp(def: &EnumDef, index: usize) -> Vec<u8> {
    let mut enum_type = Vec::new();
    pb::append_string(&mut enum_type, FIELD_ENUM_NAME, &def.name);
    for value in &def.values {
        let mut value_msg = Vec::new();
        pb::append_string(&mut value_msg, FIELD_ENUM_VALUE_NAME, &value.name);
        pb::append_int64(
            &mut value_msg,
            FIELD_ENUM_VALUE_NUMBER,
            i64::from(value.number),
        );
        pb::append_submessage(&mut enum_type, FIELD_ENUM_VALUE, &value_msg);
    }

    let mut fdp = Vec::new();
    pb::append_string(
        &mut fdp,
        FIELD_FDP_NAME,
        &format!("googlesql_enum_{index}.proto"),
    );
    pb::append_submessage(&mut fdp, FIELD_FDP_ENUM_TYPE, &enum_type);
    fdp
}

/// Appends each `u32` column index in `indices` as a repeated `int32` at
/// `field`, failing if one exceeds `i32::MAX` (indices are always small, so this
/// is a guard rather than an expected case). Shared by the graph element table
/// and node reference builders, which all carry column indices this way.
fn append_column_indices(req: &mut Vec<u8>, field: u32, indices: &[u32]) -> Result<(), Error> {
    for &index in indices {
        let value = i32::try_from(index)
            .map_err(|_| Error::Protocol("graph column index out of range".into()))?;
        pb::append_int32(req, field, value);
    }
    Ok(())
}

/// The product mode selecting `GoogleSQL`'s type surface, set via
/// [`Module::set_product_mode`].
///
/// It governs both how types render (`DOUBLE` vs `FLOAT64`) and the analysis
/// rules tied to the surface. The default is [`ProductMode::Internal`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProductMode {
    /// The internal type surface: `DOUBLE`, `INT64`, and so on. The default.
    #[default]
    Internal,
    /// The external (`BigQuery`) type surface: `FLOAT64`, `INT64`, and so on.
    External,
}

impl ProductMode {
    /// The `GoogleSQL` `ProductMode` wire value. The enum is numbered from 1, so
    /// `Internal` is 1 (`PRODUCT_INTERNAL`) and `External` is 2 (`PRODUCT_EXTERNAL`).
    const fn raw(self) -> i32 {
        match self {
            Self::Internal => 1,
            Self::External => 2,
        }
    }
}

/// A released `GoogleSQL` language version, set via [`Module::set_language_version`].
///
/// A version names the set of [`LanguageFeature`]s that shipped in it; selecting
/// one turns on exactly that set and every other feature off. Without a call the
/// [`Module`] keeps its default, the maximum feature set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LanguageVersion {
    /// `VERSION_CURRENT`: the features of the current released version.
    Current,
    /// `VERSION_1_0`.
    V1_0,
    /// `VERSION_1_1`.
    V1_1,
    /// `VERSION_1_2`.
    V1_2,
    /// `VERSION_1_3`.
    V1_3,
    /// `VERSION_1_4`.
    V1_4,
}

impl LanguageVersion {
    /// The `GoogleSQL` `LanguageVersion` wire value.
    const fn raw(self) -> i32 {
        match self {
            Self::Current => 2,
            Self::V1_0 => 10001,
            Self::V1_1 => 11001,
            Self::V1_2 => 12001,
            Self::V1_3 => 13001,
            Self::V1_4 => 14001,
        }
    }
}

/// How `GoogleSQL` resolves names that could refer to both a column and a range
/// variable (table alias), set via [`Module::set_name_resolution_mode`].
///
/// The default is [`NameResolutionMode::Default`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum NameResolutionMode {
    /// `NAME_RESOLUTION_DEFAULT`: the permissive resolution. The default.
    #[default]
    Default,
    /// `NAME_RESOLUTION_STRICT`: a name that is ambiguous between a column and a
    /// range variable is an error instead of being resolved implicitly.
    Strict,
}

impl NameResolutionMode {
    /// The `GoogleSQL` `NameResolutionMode` wire value. The enum is numbered from
    /// 1, so `Default` is 1 and `Strict` is 2.
    const fn raw(self) -> i32 {
        match self {
            Self::Default => 1,
            Self::Strict => 2,
        }
    }
}

/// How `GoogleSQL` renders an analysis error's message, set via
/// [`Module::set_error_message_mode`].
///
/// The mode changes only the text of [`SqlError::message`](crate::SqlError::message);
/// the error's kind and structured location are derived from it where present.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorMessageMode {
    /// `ERROR_MESSAGE_WITH_PAYLOAD`: the bare message, with the location carried
    /// in a structured payload.
    WithPayload,
    /// `ERROR_MESSAGE_ONE_LINE`: a single line with the location appended as
    /// `[at line:column]`.
    OneLine,
    /// `ERROR_MESSAGE_MULTI_LINE_WITH_CARET`: the message followed by the
    /// offending source line and a caret under the error position.
    MultiLineWithCaret,
}

impl ErrorMessageMode {
    /// The `GoogleSQL` `ErrorMessageMode` wire value (numbered from 1).
    const fn raw(self) -> i32 {
        match self {
            Self::WithPayload => 1,
            Self::OneLine => 2,
            Self::MultiLineWithCaret => 3,
        }
    }
}

impl Module {
    /// Selects how analysis errors render their message.
    ///
    /// Applies to every subsequent analysis on this [`Module`]. See
    /// [`ErrorMessageMode`] for the choices; when never called, `GoogleSQL`'s own
    /// default is left in place.
    pub const fn set_error_message_mode(&mut self, mode: ErrorMessageMode) {
        self.set_error_message_mode_raw(mode.raw());
    }

    /// Restricts analysis to the given statement kinds; other kinds then fail
    /// with a "Statement not supported" error.
    ///
    /// The default (and the effect of passing an empty slice, mirroring `ZetaSQL`'s
    /// `SetSupportedStatementKinds({})`) is to accept every kind. Restricting to
    /// `&[StatementKind::Query]`, for example, lets `SELECT` resolve while
    /// rejecting any DML or DDL. The restriction applies to every subsequent
    /// analysis on this [`Module`].
    ///
    /// Once any restriction is set, `SELECT` is always admitted, even when
    /// [`StatementKind::Query`] is not in `kinds`: upstream `GoogleSQL` lets a
    /// plain query through regardless of the supported set. Restricting to
    /// `&[StatementKind::Insert]` therefore still accepts `SELECT` while rejecting
    /// every other non-INSERT kind.
    pub fn set_supported_statement_kinds(&mut self, kinds: &[StatementKind]) {
        self.set_supported_statement_kinds_raw(kinds.iter().map(|k| k.node_kind()).collect());
    }

    /// Selects the product mode, which determines the type surface used for
    /// analysis and type-name rendering.
    ///
    /// The default is [`ProductMode::Internal`] (type names like `DOUBLE`,
    /// `INT64`). [`ProductMode::External`] selects the BigQuery-facing surface,
    /// where the same types render as `FLOAT64`, `INT64`, and so on. The mode
    /// applies to every subsequent analysis on this [`Module`] and to the resolved
    /// type names it returns.
    pub const fn set_product_mode(&mut self, mode: ProductMode) {
        self.set_product_mode_raw(mode.raw());
    }

    /// Restricts the language to the features of a released version.
    ///
    /// Selecting a version turns on exactly the features that shipped in it, and
    /// every other feature off. Explicit feature settings still win:
    /// [`disable_language_features`](Self::disable_language_features) subtracts
    /// from the version's set, and
    /// [`enable_only_language_features`](Self::enable_only_language_features)
    /// replaces it entirely. Without a call the maximum feature set is kept. The
    /// version applies to every subsequent parse and analysis on this [`Module`]
    /// and cannot be unset.
    pub const fn set_language_version(&mut self, version: LanguageVersion) {
        self.set_language_version_raw(version.raw());
    }

    /// Selects how names that are ambiguous between a column and a range variable
    /// resolve.
    ///
    /// The default is [`NameResolutionMode::Default`]. The mode applies to every
    /// subsequent analysis on this [`Module`].
    pub const fn set_name_resolution_mode(&mut self, mode: NameResolutionMode) {
        self.set_name_resolution_mode_raw(mode.raw());
    }

    /// Makes the keyword reserved (`true`) or not (`false`) for this [`Module`]'s
    /// parser and analyzer.
    ///
    /// Only keywords `GoogleSQL` allows to be reserved are accepted; any other
    /// keyword makes the next parse or analysis fail with an error. A later call
    /// for the same keyword replaces the earlier one. The setting applies to every
    /// subsequent parse and analysis.
    ///
    /// # Memory
    ///
    /// While any reservable keyword is configured, every parse builds a fresh
    /// `LanguageOptions` handle that is not freed until this [`Module`] is
    /// dropped, so parsing in a loop on a long-lived `Module` grows its memory.
    /// For heavy parsing, use a separate `Module` without reserved keywords, or
    /// recreate the configured one periodically. Analysis is unaffected.
    pub fn enable_reservable_keyword(&mut self, keyword: &str, reserved: bool) {
        self.set_reservable_keyword_raw(keyword, reserved);
    }

    /// Makes every reservable keyword reserved (`true`) or not (`false`).
    ///
    /// Supersedes any earlier [`enable_reservable_keyword`](Self::enable_reservable_keyword)
    /// calls; call that afterwards to refine individual keywords.
    ///
    /// # Memory
    ///
    /// While reservable keywords are configured, every parse builds a fresh
    /// `LanguageOptions` handle that is not freed until this [`Module`] is
    /// dropped, so parsing in a loop on a long-lived `Module` grows its memory.
    /// For heavy parsing, use a separate `Module` without reserved keywords, or
    /// recreate the configured one periodically. Analysis is unaffected.
    pub fn enable_all_reservable_keywords(&mut self, reserved: bool) {
        self.set_all_reservable_keywords_raw(reserved);
    }

    /// Turns off the given language features, which are otherwise all enabled.
    ///
    /// The analyzer enables the maximum feature set by default; each feature
    /// passed here is disabled on top of that, so syntax gated behind it then
    /// fails to resolve (e.g. disabling [`LanguageFeature::Qualify`] rejects the
    /// `QUALIFY` clause). Passing an empty slice disables nothing, restoring the
    /// default. The setting applies to every subsequent analysis on this
    /// [`Module`].
    pub fn disable_language_features(&mut self, features: &[LanguageFeature]) {
        self.set_disabled_language_features_raw(features.iter().map(|f| f.feature_id()).collect());
    }

    /// Enables only the given language features, starting from a minimal set with
    /// every optional feature turned off.
    ///
    /// This is the mirror image of [`disable_language_features`](Self::disable_language_features):
    /// instead of the maximum feature set minus a few, the analyzer begins with
    /// nothing optional enabled and turns on only the features passed here, so any
    /// syntax gated behind an unlisted feature fails to resolve. Passing an empty
    /// slice leaves every optional feature off. Calling this replaces any earlier
    /// [`disable_language_features`](Self::disable_language_features) choice, and
    /// the setting applies to every subsequent analysis on this [`Module`].
    pub fn enable_only_language_features(&mut self, features: &[LanguageFeature]) {
        self.set_enabled_language_features_raw(features.iter().map(|f| f.feature_id()).collect());
    }

    /// Analyzes a SQL statement against an empty catalog.
    ///
    /// Performs type inference and name resolution. Returns [`Error::GoogleSql`]
    /// on a syntax error or when a referenced name cannot be resolved (which, with
    /// an empty catalog, includes any table reference).
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_statement(&mut self, sql: &str) -> Result<(), Error> {
        self.analyze_statement_with_catalog(sql, &[])
    }

    /// Analyzes a SQL statement against a catalog populated with `tables`.
    ///
    /// Each table (and its columns) is registered as a `SimpleTable` before
    /// analysis, so queries referencing those tables resolve. Passing an empty
    /// slice is equivalent to [`Module::analyze_statement`]. Returns
    /// [`Error::GoogleSql`] on a syntax error or unresolved name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_statement_with_catalog(
        &mut self,
        sql: &str,
        tables: &[TableDef],
    ) -> Result<(), Error> {
        self.run_analysis(
            sql,
            CatalogContents::tables_only(tables),
            AnalysisOptions::default(),
            |_, _| Ok(()),
        )
    }

    /// Analyzes a standalone scalar expression and returns its inferred type.
    ///
    /// Unlike [`Module::analyze_statement`], the input is an expression (not a
    /// full statement); it resolves against a catalog populated with `tables`
    /// and the builtin functions/operators, and the returned string is the
    /// resolved type's name (e.g. `"INT64"`, `"STRING"`, `"STRUCT<a INT64>"`).
    /// The expression may reference catalog constants and functions but not table
    /// columns, which are not in scope. Returns [`Error::GoogleSql`] on a syntax
    /// error or unresolved name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_expression(&mut self, sql: &str, tables: &[TableDef]) -> Result<String, Error> {
        self.run_analysis(
            sql,
            CatalogContents::tables_only(tables),
            AnalysisOptions {
                target: AnalysisTarget::Expression,
                ..AnalysisOptions::default()
            },
            Self::expression_type,
        )
    }

    /// Analyzes a standalone scalar expression that may reference `columns` by
    /// name, and returns its inferred type.
    ///
    /// Unlike [`Module::analyze_expression`], each [`ColumnDef`] in `columns` is
    /// an in-scope expression column the expression may reference by its bare name
    /// (e.g. `a + b` over two `INT64` columns resolves to `INT64`), modeling the
    /// row an expression is evaluated against — a generated column, `CHECK`
    /// constraint, or computed default. The builtin functions and operators are
    /// still in scope; only catalog tables, constants, and functions are not (use
    /// [`Module::analyze_expression_in`] with [`Catalog::expression_columns`] for
    /// those). Returns [`Error::GoogleSql`] on a syntax error or unresolved name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_expression_with_columns(
        &mut self,
        sql: &str,
        columns: &[ColumnDef],
    ) -> Result<String, Error> {
        self.run_analysis(
            sql,
            CatalogContents::expression_columns_only(columns),
            AnalysisOptions {
                target: AnalysisTarget::Expression,
                ..AnalysisOptions::default()
            },
            Self::expression_type,
        )
    }

    /// Analyzes every statement in a possibly multi-statement `sql` against a
    /// catalog populated with `tables`, returning how many statements were
    /// analyzed.
    ///
    /// Statements are separated by semicolons (a trailing semicolon is optional);
    /// each is resolved in turn against the same catalog. Analysis stops at the
    /// first statement that fails, returning [`Error::GoogleSql`] with a location
    /// relative to the whole script. An empty or whitespace-only script yields
    /// `0`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_statements(&mut self, sql: &str, tables: &[TableDef]) -> Result<usize, Error> {
        let analyzed = self.run_multi_analysis(
            sql,
            CatalogContents::tables_only(tables),
            AnalysisOptions::default(),
            |_, _| Ok(()),
        )?;
        Ok(analyzed.len())
    }

    /// Infers the type of each undeclared positional (`?`) parameter in `sql`,
    /// against a catalog populated with `tables`.
    ///
    /// The statement is analyzed in positional parameter mode with undeclared
    /// parameters allowed, so each `?` gets a type inferred from how it is used.
    /// The returned type names are in positional order (e.g. `["INT64", "STRING"]`
    /// for the first and second `?`); a statement with no parameters yields an
    /// empty vec. This discovers a query's parameter signature without declaring
    /// it up front. Returns [`Error::GoogleSql`] on a syntax error or unresolved
    /// name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn undeclared_parameter_types(
        &mut self,
        sql: &str,
        tables: &[TableDef],
    ) -> Result<Vec<String>, Error> {
        self.run_analysis(
            sql,
            CatalogContents::tables_only(tables),
            AnalysisOptions {
                positional_parameters: true,
                ..AnalysisOptions::default()
            },
            Self::undeclared_positional_parameters,
        )
    }

    /// Resolves a type name to its canonical resolved type name.
    ///
    /// Parses and analyzes `type_name` (e.g. `"INT64"`, `"ARRAY<STRING>"`,
    /// `"STRUCT<a INT64, b STRING>"`) against a catalog populated with `tables`,
    /// returning the resolved type's name. Structural types round-trip; catalog
    /// entries here only matter for named types, so [`Module::analyze_type_in`] is
    /// the useful counterpart when resolving catalog-defined type names. Returns
    /// [`Error::GoogleSql`] for a malformed or unknown type name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_type(&mut self, type_name: &str, tables: &[TableDef]) -> Result<String, Error> {
        self.run_analysis(
            type_name,
            CatalogContents::tables_only(tables),
            AnalysisOptions {
                target: AnalysisTarget::Type,
                ..AnalysisOptions::default()
            },
            Self::resolved_type_name,
        )
    }

    /// Analyzes a query and returns its resolved output schema.
    ///
    /// Like [`Module::analyze_statement_with_catalog`], but instead of only
    /// reporting success it returns one [`OutputColumn`] per column the query
    /// produces, each carrying the column's name and resolved type. Non-query
    /// statements have no output schema and yield an empty vec. Returns
    /// [`Error::GoogleSql`] on a syntax error or unresolved name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_output_columns(
        &mut self,
        sql: &str,
        tables: &[TableDef],
    ) -> Result<Vec<OutputColumn>, Error> {
        self.run_analysis(
            sql,
            CatalogContents::tables_only(tables),
            AnalysisOptions::default(),
            Self::output_columns,
        )
    }

    /// Analyzes a query and returns the tables it reads, each with the columns
    /// actually referenced.
    ///
    /// Walks the resolved tree for every table scan, so the reported columns are
    /// pruned to those the query needs. Non-query statements read no tables and
    /// yield an empty vec. Returns [`Error::GoogleSql`] on a syntax error or
    /// unresolved name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn referenced_tables(
        &mut self,
        sql: &str,
        tables: &[TableDef],
    ) -> Result<Vec<TableRef>, Error> {
        let opts = AnalysisOptions {
            prune_columns: true,
            ..AnalysisOptions::default()
        };
        self.run_analysis(
            sql,
            CatalogContents::tables_only(tables),
            opts,
            Self::referenced_tables_of,
        )
    }

    /// Analyzes a statement and returns its resolved AST as a self-contained tree.
    ///
    /// Each [`ResolvedNode`] exposes its kind and children, mirroring the parser's
    /// [`Module::parse_statement`] tree for the analyzer's typed output. Returns
    /// `Ok(None)` for a statement that produces no resolved output, or
    /// [`Error::GoogleSql`] on a syntax error or unresolved name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn resolved_tree(
        &mut self,
        sql: &str,
        tables: &[TableDef],
    ) -> Result<Option<ResolvedNode>, Error> {
        let opts = AnalysisOptions {
            record_parse_locations: true,
            ..AnalysisOptions::default()
        };
        self.run_analysis(
            sql,
            CatalogContents::tables_only(tables),
            opts,
            Self::resolved_tree_of,
        )
    }

    /// Analyzes a SQL statement against `catalog`, which may declare both tables
    /// and user-defined functions.
    ///
    /// The [`Catalog`] counterpart of [`Module::analyze_statement_with_catalog`]:
    /// besides tables, any [`FunctionDef`] it carries is registered so calls to
    /// that function resolve. Returns [`Error::GoogleSql`] on a syntax error or
    /// unresolved name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_statement_in(&mut self, sql: &str, catalog: &Catalog) -> Result<(), Error> {
        self.run_analysis(
            sql,
            CatalogContents::of(catalog),
            AnalysisOptions::default(),
            |_, _| Ok(()),
        )
    }

    /// Analyzes a standalone scalar expression against `catalog` and returns its
    /// inferred type.
    ///
    /// The [`Catalog`] counterpart of [`Module::analyze_expression`]: besides
    /// tables, the expression may reference the catalog's constants and
    /// user-defined functions.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_expression_in(&mut self, sql: &str, catalog: &Catalog) -> Result<String, Error> {
        self.run_analysis(
            sql,
            CatalogContents::of(catalog),
            AnalysisOptions {
                target: AnalysisTarget::Expression,
                ..AnalysisOptions::default()
            },
            Self::expression_type,
        )
    }

    /// Analyzes every statement in a possibly multi-statement `sql` against
    /// `catalog`, returning how many statements were analyzed.
    ///
    /// The [`Catalog`] counterpart of [`Module::analyze_statements`]: each
    /// statement resolves against the catalog's tables and user-defined functions.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_statements_in(&mut self, sql: &str, catalog: &Catalog) -> Result<usize, Error> {
        let analyzed = self.run_multi_analysis(
            sql,
            CatalogContents::of(catalog),
            AnalysisOptions::default(),
            |_, _| Ok(()),
        )?;
        Ok(analyzed.len())
    }

    /// Infers the type of each undeclared positional (`?`) parameter in `sql`,
    /// against `catalog`.
    ///
    /// The [`Catalog`] counterpart of [`Module::undeclared_parameter_types`]: a
    /// parameter compared against a catalog table's column infers that column's
    /// type.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn undeclared_parameter_types_in(
        &mut self,
        sql: &str,
        catalog: &Catalog,
    ) -> Result<Vec<String>, Error> {
        self.run_analysis(
            sql,
            CatalogContents::of(catalog),
            AnalysisOptions {
                positional_parameters: true,
                ..AnalysisOptions::default()
            },
            Self::undeclared_positional_parameters,
        )
    }

    /// Resolves a type name against `catalog` to its canonical resolved type name.
    ///
    /// The [`Catalog`] counterpart of [`Module::analyze_type`]: `type_name` may
    /// reference the catalog's named types (and other catalog-defined type names),
    /// which resolve to their underlying type.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_type_in(&mut self, type_name: &str, catalog: &Catalog) -> Result<String, Error> {
        self.run_analysis(
            type_name,
            CatalogContents::of(catalog),
            AnalysisOptions {
                target: AnalysisTarget::Type,
                ..AnalysisOptions::default()
            },
            Self::resolved_type_name,
        )
    }

    /// Analyzes a query against `catalog` and returns its resolved output schema.
    ///
    /// The [`Catalog`] counterpart of [`Module::analyze_output_columns`], also
    /// resolving calls to the catalog's user-defined functions.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn analyze_output_columns_in(
        &mut self,
        sql: &str,
        catalog: &Catalog,
    ) -> Result<Vec<OutputColumn>, Error> {
        self.run_analysis(
            sql,
            CatalogContents::of(catalog),
            AnalysisOptions::default(),
            Self::output_columns,
        )
    }

    /// Analyzes a query against `catalog` and returns the tables it reads, each
    /// with the columns actually referenced.
    ///
    /// The [`Catalog`] counterpart of [`Module::referenced_tables`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn referenced_tables_in(
        &mut self,
        sql: &str,
        catalog: &Catalog,
    ) -> Result<Vec<TableRef>, Error> {
        let opts = AnalysisOptions {
            prune_columns: true,
            ..AnalysisOptions::default()
        };
        self.run_analysis(
            sql,
            CatalogContents::of(catalog),
            opts,
            Self::referenced_tables_of,
        )
    }

    /// Analyzes a statement against `catalog` and returns its resolved AST as a
    /// self-contained tree.
    ///
    /// The [`Catalog`] counterpart of [`Module::resolved_tree`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::GoogleSql`] if `GoogleSQL` rejects the input (a syntax error or,
    /// where applicable, an unresolved name), and [`Error::Wasm`], [`Error::Memory`] or
    /// [`Error::Protocol`] on an engine, memory or response-contract failure.
    pub fn resolved_tree_in(
        &mut self,
        sql: &str,
        catalog: &Catalog,
    ) -> Result<Option<ResolvedNode>, Error> {
        let opts = AnalysisOptions {
            record_parse_locations: true,
            ..AnalysisOptions::default()
        };
        self.run_analysis(
            sql,
            CatalogContents::of(catalog),
            opts,
            Self::resolved_tree_of,
        )
    }

    /// Runs the full analysis pipeline, invoking `extract` on the resulting
    /// `AnalyzerOutput` while every analyzer handle is still alive.
    ///
    /// When `prune_columns` is set, table scans expose only the columns the query
    /// references; this matters only for extractors that inspect scan columns
    /// (i.e. lineage), so the schema/success APIs leave it off.
    ///
    /// Every wasm-side handle acquired during the analysis is an RAII [`Handle`]
    /// that enqueues its own free on drop; the enclosing [`with_frees`](Module::with_frees)
    /// releases them all, whether the analysis succeeded or failed. All the
    /// handles stay alive until `extract` returns, so it reads the `AnalyzerOutput`
    /// (and the catalog/type factory that own its nodes and types) intact.
    fn run_analysis<T>(
        &mut self,
        sql: &str,
        catalog: CatalogContents,
        opts: AnalysisOptions,
        extract: impl FnOnce(&mut Self, u64) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // The single-statement pipeline: one `AnalyzeStatement`/`AnalyzeExpression`/
        // `AnalyzeType` call, then `extract` on its output.
        self.run_pipeline(sql, catalog, opts, move |module, sql, call, catalog, tf| {
            module.analyze(sql, call, catalog, tf, extract)
        })
    }

    /// Runs the analysis pipeline over every statement in a possibly
    /// multi-statement `sql`, invoking `extract` on each statement's
    /// `AnalyzerOutput` in turn and collecting the results.
    ///
    /// The catalog and options are built once and shared across all statements, so
    /// the extractor sees each statement resolved against the same catalog. A
    /// statement that fails analysis stops the run and its error is returned.
    fn run_multi_analysis<T>(
        &mut self,
        sql: &str,
        catalog: CatalogContents,
        opts: AnalysisOptions,
        extract: impl FnMut(&mut Self, u64) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        self.run_pipeline(sql, catalog, opts, move |module, sql, call, catalog, tf| {
            module.analyze_each(sql, call, catalog, tf, extract)
        })
    }

    /// Sets up the shared analysis state — `AnalyzerOptions`, language features,
    /// the catalog, and the type factory — then hands control to `terminal`, which
    /// performs the actual analyzer call(s) and reads their output while every
    /// handle is still alive.
    ///
    /// When `prune_columns` is set, table scans expose only the columns the query
    /// references; this matters only for extractors that inspect scan columns
    /// (i.e. lineage), so the schema/success APIs leave it off.
    ///
    /// Every wasm-side handle acquired during the analysis is an RAII [`Handle`]
    /// that enqueues its own free on drop; the enclosing [`with_frees`](Module::with_frees)
    /// releases them all, whether the analysis succeeded or failed. All the
    /// handles stay alive until `terminal` returns, so it reads the `AnalyzerOutput`
    /// (and the catalog/type factory that own its nodes and types) intact.
    fn run_pipeline<R>(
        &mut self,
        sql: &str,
        catalog: CatalogContents,
        opts: AnalysisOptions,
        terminal: impl FnOnce(&mut Self, &str, AnalyzerCall, u64, u64) -> Result<R, Error>,
    ) -> Result<R, Error> {
        self.with_frees(move |module| {
            let options = module.acquire_handle(
                SVC_ANALYZER_OPTIONS,
                MID_NEW_ANALYZER_OPTIONS,
                &[],
                SVC_ANALYZER_OPTIONS,
                MID_FREE_ANALYZER_OPTIONS,
            )?;
            // Declared parameters switch on strict parameter mode (undeclared
            // parameters rejected, declared ones type-checked); with none
            // declared, undeclared parameters stay allowed so a bare `@param`
            // resolves with an inferred type.
            module.configure_options(options.ptr(), opts, catalog.parameters.is_empty())?;
            // Enable the maximum language feature set so gated syntax such as the
            // `QUALIFY` clause resolves.
            let language = module.language_options()?;
            module.set_options_language(options.ptr(), language)?;
            let call = AnalyzerCall {
                options: options.ptr(),
                mid: opts.target.mid(),
                frees_output: opts.target.frees_output(),
            };
            module.analyze_with_options(sql, call, catalog, terminal)
        })
    }

    /// Applies analysis options. When `allow_undeclared_parameters` is set, a
    /// statement using `@param` resolves (with the parameter's type inferred from
    /// context) instead of erroring; this leaves parameter-free statements
    /// unaffected. It is cleared when the caller declares typed parameters, which
    /// are mutually exclusive with undeclared ones in `GoogleSQL`. Enables column
    /// pruning when requested so table scans expose only referenced columns, and
    /// parse-location recording so resolved nodes carry their source byte range.
    fn configure_options(
        &mut self,
        options: u64,
        opts: AnalysisOptions,
        allow_undeclared_parameters: bool,
    ) -> Result<(), Error> {
        self.set_options_bool(
            options,
            MID_SET_ALLOW_UNDECLARED_PARAMETERS,
            allow_undeclared_parameters,
        )?;
        if opts.prune_columns {
            self.set_options_bool(options, MID_SET_PRUNE_UNUSED_COLUMNS, true)?;
        }
        if opts.record_parse_locations {
            self.set_options_int32(
                options,
                MID_SET_PARSE_LOCATION_RECORD_TYPE,
                PARSE_LOCATION_RECORD_FULL_NODE_SCOPE,
            )?;
        }
        if opts.positional_parameters {
            self.set_options_int32(options, MID_SET_PARAMETER_MODE, PARAMETER_MODE_POSITIONAL)?;
        }
        if let Some(mode) = self.error_message_mode() {
            self.set_options_int32(options, MID_SET_ERROR_MESSAGE_MODE, mode)?;
        }
        Ok(())
    }

    /// Wires a `LanguageOptions` handle into an `AnalyzerOptions` handle.
    fn set_options_language(&mut self, options: u64, language: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, options);
        pb::append_handle(&mut req, 2, language);
        let resp = self.invoke(SVC_ANALYZER_OPTIONS, MID_SET_LANGUAGE, &req)?;
        check_error(&resp)
    }

    /// Sets one boolean flag on an `AnalyzerOptions` handle.
    fn set_options_bool(&mut self, options: u64, mid: i32, value: bool) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, options);
        pb::append_bool(&mut req, 2, value);
        let resp = self.invoke(SVC_ANALYZER_OPTIONS, mid, &req)?;
        check_error(&resp)
    }

    /// Sets one enum/int32 option on an `AnalyzerOptions` handle.
    fn set_options_int32(&mut self, options: u64, mid: i32, value: i32) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, options);
        pb::append_int32(&mut req, 2, value);
        let resp = self.invoke(SVC_ANALYZER_OPTIONS, mid, &req)?;
        check_error(&resp)
    }

    /// Builds the `TypeFactory` handle and runs the analysis against it. The
    /// factory outlives the analysis (it owns the resolved output's types) and is
    /// freed by the top-level [`flush_frees`](Module::flush_frees).
    fn analyze_with_options<R>(
        &mut self,
        sql: &str,
        call: AnalyzerCall,
        catalog: CatalogContents,
        terminal: impl FnOnce(&mut Self, &str, AnalyzerCall, u64, u64) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let type_factory = self.acquire_handle(
            SVC_TYPE_FACTORY,
            MID_NEW_TYPE_FACTORY,
            &[],
            SVC_TYPE_FACTORY,
            MID_FREE_TYPE_FACTORY,
        )?;
        self.analyze_with_catalog(sql, call, type_factory.ptr(), catalog, terminal)
    }

    /// Builds a `SimpleCatalog` handle over `type_factory`, populates it with the
    /// catalog contents, and runs the analysis. The catalog outlives the analysis
    /// (it owns the resolved output's nodes) and is freed by the top-level
    /// [`flush_frees`](Module::flush_frees).
    fn analyze_with_catalog<R>(
        &mut self,
        sql: &str,
        call: AnalyzerCall,
        type_factory: u64,
        contents: CatalogContents,
        terminal: impl FnOnce(&mut Self, &str, AnalyzerCall, u64, u64) -> Result<R, Error>,
    ) -> Result<R, Error> {
        // Before any guest call: a rejected name must not leave a half-built catalog.
        check_catalog_names(&contents, true)?;
        let mut catalog_req = Vec::new();
        pb::append_string(&mut catalog_req, 1, "");
        pb::append_handle(&mut catalog_req, 2, type_factory);
        let catalog = self.acquire_handle(
            SVC_SIMPLE_CATALOG,
            MID_NEW_SIMPLE_CATALOG,
            &catalog_req,
            SVC_SIMPLE_CATALOG,
            MID_FREE_SIMPLE_CATALOG,
        )?;
        self.add_builtin_functions(catalog.ptr())?;
        self.populate_and_analyze(sql, call, catalog.ptr(), type_factory, contents, terminal)
    }

    /// Registers a catalog's declarations and runs the analysis via `terminal`.
    /// Every handle created while populating the catalog stays alive until
    /// `terminal` returns and is freed by the top-level
    /// [`flush_frees`](Module::flush_frees).
    fn populate_and_analyze<R>(
        &mut self,
        sql: &str,
        call: AnalyzerCall,
        catalog: u64,
        type_factory: u64,
        contents: CatalogContents,
        terminal: impl FnOnce(&mut Self, &str, AnalyzerCall, u64, u64) -> Result<R, Error>,
    ) -> Result<R, Error> {
        // Bound (not `_`) so these handles stay alive across the analysis and
        // enqueue their frees only after it returns: dropping them earlier would
        // order their frees ahead of the AnalyzerOutput that references them.
        //
        // The descriptor pool is built first so proto type resolution during
        // catalog population can find its messages; proto descriptors are a
        // top-level setting, like query parameters below.
        let mut handles = Vec::new();
        self.setup_descriptor_pool(contents.proto_files, &mut handles)?;
        handles.extend(self.populate_catalog(catalog, type_factory, contents)?);
        // Query parameters are an analysis-wide `AnalyzerOptions` setting rather
        // than a catalog declaration, so only the top-level contents supply them.
        self.add_query_parameters(call.options, type_factory, contents.parameters)?;
        // Expression columns are the same kind of analysis-wide `AnalyzerOptions`
        // setting as parameters, so only the top-level contents supply them.
        self.add_expression_columns(call.options, type_factory, contents.expression_columns)?;
        let result = terminal(self, sql, call, catalog, type_factory);
        drop(handles);
        result
    }

    /// Registers every declaration in `contents` into `catalog`, recursing into
    /// nested sub-catalogs, and returns all wasm-side handles created so the
    /// caller keeps them alive across the analysis.
    ///
    /// A sub-catalog is a plain [`SimpleCatalog`] added under its name via
    /// `AddCatalog2`, which does not take ownership; like the tables and
    /// functions it holds, it is referenced by the resolved output and so must
    /// outlive the analysis. Sub-catalogs intentionally do not receive the
    /// builtin functions and types (added only to the root), so they act as pure
    /// namespaces. A failure part way through drops the handles built so far,
    /// enqueueing their frees.
    fn populate_catalog(
        &mut self,
        catalog: u64,
        type_factory: u64,
        contents: CatalogContents,
    ) -> Result<Vec<Handle>, Error> {
        let mut handles = self.add_tables(catalog, type_factory, contents.tables)?;
        handles.extend(self.add_functions(catalog, type_factory, contents.functions)?);
        handles.extend(self.add_constants(catalog, contents.constants)?);
        handles.extend(self.add_table_functions(
            catalog,
            type_factory,
            contents.table_functions,
        )?);
        self.add_procedures(catalog, type_factory, contents.procedures, &mut handles)?;
        self.add_connections(catalog, contents.connections, &mut handles)?;
        self.add_types(catalog, type_factory, contents.types)?;
        self.add_enums(catalog, type_factory, contents.enums, &mut handles)?;
        self.add_property_graphs(
            catalog,
            type_factory,
            contents.property_graphs,
            &mut handles,
        )?;
        for sub in contents.catalogs {
            let child = self.new_simple_catalog(&sub.name, type_factory)?;
            let child_handles = self.populate_catalog(
                child.ptr(),
                type_factory,
                CatalogContents::of(&sub.catalog),
            )?;
            self.register_catalog(catalog, &sub.name, child.ptr())?;
            handles.extend(child_handles);
            handles.push(child);
        }
        Ok(handles)
    }

    /// Registers each table into `catalog`, returning the created `SimpleTable`
    /// handles so the caller keeps them alive across the analysis. A failure part
    /// way through drops the handles built so far, enqueueing their frees.
    fn add_tables(
        &mut self,
        catalog: u64,
        type_factory: u64,
        tables: &[TableDef],
    ) -> Result<Vec<Handle>, Error> {
        let mut handles = Vec::with_capacity(tables.len());
        for table in tables {
            handles.push(self.add_table(catalog, type_factory, table)?);
        }
        Ok(handles)
    }

    /// Creates a `SimpleTable`, adds its columns, and registers it under its
    /// name in `catalog`, returning the table handle for the caller to keep alive
    /// across the analysis. On failure the partially built table's handle drops,
    /// enqueueing its free.
    fn add_table(
        &mut self,
        catalog: u64,
        type_factory: u64,
        table: &TableDef,
    ) -> Result<Handle, Error> {
        let mut table_req = Vec::new();
        pb::append_string(&mut table_req, 1, &table.name);
        pb::append_uint64(&mut table_req, 2, 0); // serialization id (unused)
        let handle = self.acquire_handle(
            SVC_SIMPLE_TABLE,
            MID_NEW_SIMPLE_TABLE,
            &table_req,
            SVC_SIMPLE_TABLE,
            MID_FREE_SIMPLE_TABLE,
        )?;

        self.add_columns(handle.ptr(), type_factory, &table.name, &table.columns)?;
        self.register_table(catalog, &table.name, handle.ptr())?;
        Ok(handle)
    }

    /// Adds each column to `table`, transferring ownership so freeing the table
    /// frees the columns. A column that cannot be attached is freed before the
    /// error is returned.
    fn add_columns(
        &mut self,
        table: u64,
        type_factory: u64,
        table_name: &str,
        columns: &[ColumnDef],
    ) -> Result<(), Error> {
        for column in columns {
            let type_handle = self.build_column_type(type_factory, &column.ty)?;

            let mut column_req = Vec::new();
            pb::append_string(&mut column_req, 1, table_name);
            pb::append_string(&mut column_req, 2, &column.name);
            pb::append_handle(&mut column_req, 3, type_handle);
            pb::append_bool(&mut column_req, 4, false); // is_pseudo_column
            pb::append_bool(&mut column_req, 5, true); // is_writable_column
            let column_handle =
                self.new_handle(SVC_SIMPLE_COLUMN, MID_NEW_SIMPLE_COLUMN, &column_req)?;

            let mut add_req = Vec::new();
            pb::append_handle(&mut add_req, 1, table);
            pb::append_handle(&mut add_req, 2, column_handle);
            pb::append_bool(&mut add_req, 3, true); // the table takes ownership
            match self
                .invoke(SVC_SIMPLE_TABLE, MID_ADD_COLUMN_OWNED, &add_req)
                .and_then(|resp| check_error(&resp))
            {
                Ok(()) => {}
                Err(e) => {
                    // Free the orphaned column while unwinding `e`. The original
                    // error stays primary; a failed free is reported alongside it
                    // rather than dropped, since it strands a guest allocation.
                    let cleanup = self
                        .invoke(
                            SVC_SIMPLE_COLUMN,
                            MID_FREE_SIMPLE_COLUMN,
                            &pb::handle_arg(column_handle),
                        )
                        .and_then(|resp| check_error(&resp));
                    return Err(match cleanup {
                        Ok(()) => e,
                        Err(cleanup_err) => Error::Wasm(format!(
                            "{e}; additionally failed to free the orphaned column: {cleanup_err}"
                        )),
                    });
                }
            }
        }
        Ok(())
    }

    /// Builds a `GoogleSQL` type handle for `ty` via `type_factory`, recursing into
    /// element types. The returned type is owned by the factory (reclaimed when
    /// the factory is freed), so it is not registered for an individual free —
    /// matching how the scalar getters' types are handled.
    fn build_column_type(&mut self, type_factory: u64, ty: &ColumnType) -> Result<u64, Error> {
        match ty {
            ColumnType::Array(element) => {
                let element_type = self.build_column_type(type_factory, element)?;
                self.make_array_type(type_factory, element_type)
            }
            ColumnType::Struct(fields) => self.make_struct_type(type_factory, fields),
            ColumnType::Range(element) => {
                let element_type = self.build_column_type(type_factory, element)?;
                self.make_range_type(type_factory, element_type)
            }
            ColumnType::Map(key, value) => {
                let key_type = self.build_column_type(type_factory, key)?;
                let value_type = self.build_column_type(type_factory, value)?;
                self.make_map_type(type_factory, key_type, value_type)
            }
            ColumnType::Proto(name) => {
                let pool = self.descriptor_pool.ok_or_else(|| {
                    Error::Protocol(format!(
                        "proto type {name} requires the catalog to declare proto_files"
                    ))
                })?;
                let message = self.find_message_type(pool, name)?;
                self.make_proto_type(type_factory, message)
            }
            scalar => {
                let mid = scalar.scalar_type_factory_mid().ok_or_else(|| {
                    Error::Protocol("column type has no type factory getter".into())
                })?;
                self.new_handle(SVC_TYPE_FACTORY, mid, &pb::handle_arg(type_factory))
            }
        }
    }

    /// Wraps `element` in an `ARRAY<...>` type via `TypeFactory::MakeArrayType`.
    /// `GoogleSQL` rejects arrays of arrays, surfacing as [`Error::GoogleSql`].
    fn make_array_type(&mut self, type_factory: u64, element: u64) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, type_factory);
        pb::append_handle(&mut req, 2, element);
        let resp = self.invoke(SVC_TYPE_FACTORY, MID_MAKE_ARRAY_TYPE, &req)?;
        check_error(&resp)?;
        let ptr = pb::read_handle_at_field(&resp, 2)?;
        if ptr == 0 {
            return Err(Error::Protocol("MakeArrayType returned null".into()));
        }
        Ok(ptr)
    }

    /// Wraps `element` in a `RANGE<...>` type via `TypeFactory::MakeRangeType`.
    /// `GoogleSQL` allows only `DATE`/`DATETIME`/`TIMESTAMP` elements; any other
    /// surfaces as [`Error::GoogleSql`].
    fn make_range_type(&mut self, type_factory: u64, element: u64) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, type_factory);
        pb::append_handle(&mut req, 2, element);
        let resp = self.invoke(SVC_TYPE_FACTORY, MID_MAKE_RANGE_TYPE, &req)?;
        check_error(&resp)?;
        let ptr = pb::read_handle_at_field(&resp, 2)?;
        if ptr == 0 {
            return Err(Error::Protocol("MakeRangeType returned null".into()));
        }
        Ok(ptr)
    }

    /// Builds a `MAP<K, V>` type from `key` and `value` via
    /// `TypeFactory::MakeMapType`. `GoogleSQL` requires the key type to support
    /// grouping and gates the type behind a language feature; an unsupported key
    /// or a disabled feature surfaces as [`Error::GoogleSql`].
    fn make_map_type(&mut self, type_factory: u64, key: u64, value: u64) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, type_factory);
        pb::append_handle(&mut req, 2, key);
        pb::append_handle(&mut req, 3, value);
        let resp = self.invoke(SVC_TYPE_FACTORY, MID_MAKE_MAP_TYPE, &req)?;
        check_error(&resp)?;
        let ptr = pb::read_handle_at_field(&resp, 1)?;
        if ptr == 0 {
            return Err(Error::Protocol("MakeMapType returned null".into()));
        }
        Ok(ptr)
    }

    /// Assembles a `STRUCT<...>` type from `fields` via `TypeFactory::MakeStructType`.
    ///
    /// Each field's type is built first (recursing through the same builder), then
    /// carried as a `{name, type}` submessage repeated at field 2 of the request.
    fn make_struct_type(
        &mut self,
        type_factory: u64,
        fields: &[StructField],
    ) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, type_factory);
        for field in fields {
            let field_type = self.build_column_type(type_factory, &field.ty)?;
            let mut field_msg = Vec::new();
            pb::append_string(&mut field_msg, 1, &field.name);
            pb::append_handle(&mut field_msg, 2, field_type);
            pb::append_submessage(&mut req, 2, &field_msg);
        }
        let resp = self.invoke(SVC_TYPE_FACTORY, MID_MAKE_STRUCT_TYPE, &req)?;
        check_error(&resp)?;
        let ptr = pb::read_handle_at_field(&resp, 2)?;
        if ptr == 0 {
            return Err(Error::Protocol("MakeStructType returned null".into()));
        }
        Ok(ptr)
    }

    /// Registers `table` under `name` in `catalog` (non-owning).
    fn register_table(&mut self, catalog: u64, name: &str, table: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, table);
        let resp = self.invoke(SVC_SIMPLE_CATALOG, MID_ADD_TABLE_NAMED, &req)?;
        check_error(&resp)
    }

    /// Builds a named, empty `SimpleCatalog` over `type_factory`, returning its
    /// handle for the caller to populate and keep alive across the analysis.
    fn new_simple_catalog(&mut self, name: &str, type_factory: u64) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, name);
        pb::append_handle(&mut req, 2, type_factory);
        self.acquire_handle(
            SVC_SIMPLE_CATALOG,
            MID_NEW_SIMPLE_CATALOG,
            &req,
            SVC_SIMPLE_CATALOG,
            MID_FREE_SIMPLE_CATALOG,
        )
    }

    /// Registers `child` as a nested catalog under `name` in `parent`
    /// (non-owning: `parent` references `child` without freeing it).
    fn register_catalog(&mut self, parent: u64, name: &str, child: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, parent);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, child);
        let resp = self.invoke(SVC_SIMPLE_CATALOG, MID_ADD_CATALOG_NAMED, &req)?;
        check_error(&resp)
    }

    /// Registers each function into `catalog`, returning every wasm-side handle
    /// created along the way so the caller keeps them alive across the analysis.
    ///
    /// A `Function` references its `FunctionSignature`, which references its
    /// `FunctionArgumentType`s, all by raw pointer; the catalog references the
    /// `Function` without owning it. So none may be freed until the analysis (and
    /// the `AnalyzerOutput` that may reference the function) is done — the caller
    /// holds the returned handles until then.
    fn add_functions(
        &mut self,
        catalog: u64,
        type_factory: u64,
        functions: &[FunctionDef],
    ) -> Result<Vec<Handle>, Error> {
        let mut handles = Vec::with_capacity(functions.len());
        for function in functions {
            self.add_function(catalog, type_factory, function, &mut handles)?;
        }
        Ok(handles)
    }

    /// Builds a `Function` from `function` and registers it into `catalog`.
    /// Every acquired handle is pushed onto `handles` so it outlives the analysis.
    fn add_function(
        &mut self,
        catalog: u64,
        type_factory: u64,
        function: &FunctionDef,
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        if function.signatures.is_empty() {
            return Err(Error::Protocol(format!(
                "function `{}` has no signatures",
                function.name
            )));
        }
        if function.kind == FunctionKind::Scalar && function.options.supports_over_clause {
            // The guest aborts ("Scalar functions cannot support the OVER clause").
            return Err(Error::Protocol(format!(
                "scalar function `{}` cannot support an OVER clause; use FunctionKind::Aggregate or FunctionKind::Analytic",
                function.name
            )));
        }
        let mut signature_ptrs = Vec::with_capacity(function.signatures.len());
        for signature in &function.signatures {
            let result_arg = self.build_argument_type(type_factory, &signature.return_type)?;
            let argument_ptrs = self.build_signature_arguments(type_factory, signature, handles)?;
            let handle = if signature.options.is_default() {
                self.new_function_signature(result_arg.ptr(), &argument_ptrs)?
            } else {
                let options = self.new_function_signature_options(&signature.options)?;
                let handle = self.new_function_signature_with_options(
                    result_arg.ptr(),
                    &argument_ptrs,
                    options.ptr(),
                )?;
                // The signature references its options by raw pointer.
                handles.push(options);
                handle
            };
            signature_ptrs.push(handle.ptr());
            handles.push(result_arg);
            handles.push(handle);
        }

        if function.options.window_ordering_support == WindowOrderSupport::Unsupported {
            let handle = self.new_function(function, &signature_ptrs)?;
            self.register_function(catalog, handle.ptr())?;
            handles.push(handle);
        } else {
            let ptr =
                self.new_window_ordered_function(type_factory, function, &signature_ptrs, handles)?;
            self.register_function(catalog, ptr)?;
        }
        Ok(())
    }

    /// Builds the argument types of `signature`, giving each its cardinality.
    fn build_signature_arguments(
        &mut self,
        type_factory: u64,
        signature: &SignatureDef,
        handles: &mut Vec<Handle>,
    ) -> Result<Vec<u64>, Error> {
        let count = signature.arguments.len();
        if !signature.cardinalities.is_empty() && signature.cardinalities.len() != count {
            return Err(Error::Protocol(format!(
                "signature has {count} arguments but {} cardinalities",
                signature.cardinalities.len()
            )));
        }
        if !signature.argument_options.is_empty() && signature.argument_options.len() != count {
            return Err(Error::Protocol(format!(
                "signature has {count} arguments but {} argument options",
                signature.argument_options.len()
            )));
        }
        let no_options = ArgumentOptions::default();
        let mut argument_ptrs = Vec::with_capacity(count);
        for (index, argument) in signature.arguments.iter().enumerate() {
            let cardinality = signature
                .cardinalities
                .get(index)
                .copied()
                .unwrap_or_default();
            let options = signature.argument_options.get(index).unwrap_or(&no_options);
            validate_argument_options(index, cardinality, options)?;
            if cardinality == ArgumentCardinality::Required && options.is_empty() {
                let handle = self.build_argument_type(type_factory, argument)?;
                argument_ptrs.push(handle.ptr());
                handles.push(handle);
            } else {
                argument_ptrs.push(self.build_cardinality_argument_type(
                    type_factory,
                    argument,
                    cardinality,
                    options,
                    None,
                    handles,
                )?);
            }
        }
        Ok(argument_ptrs)
    }

    /// Parses a serialized `FunctionProto` and deserializes it into a `Function`.
    /// Returns the proto and the function handles; the function is only valid
    /// while the caller keeps both alive.
    fn deserialize_function(
        &mut self,
        function_proto: &[u8],
        type_factory: u64,
    ) -> Result<(Handle, Handle), Error> {
        let proto = self.acquire_handle(
            SVC_FUNCTION_PROTO,
            MID_NEW_FUNCTION_PROTO,
            &[],
            SVC_FUNCTION_PROTO,
            MID_FREE_FUNCTION_PROTO,
        )?;
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, proto.ptr());
        pb::append_submessage(&mut req, 2, function_proto);
        let resp = self.invoke(SVC_MESSAGE_LITE, MID_PARSE_FROM_STRING, &req)?;
        check_error(&resp)?;
        if !pb::read_bool_at_field(&resp, 1)? {
            return Err(Error::Protocol(
                "ParseFromString rejected the carrier function".into(),
            ));
        }

        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, proto.ptr());
        pb::append_handle(&mut req, 3, type_factory);
        let function = self.acquire_handle(
            SVC_FUNCTION,
            MID_FUNCTION_DESERIALIZE,
            &req,
            SVC_FUNCTION,
            MID_FREE_FUNCTION,
        )?;
        Ok((proto, function))
    }

    /// Builds a function that sets a
    /// [`window_ordering_support`](FunctionOptions::window_ordering_support). The
    /// ABI's `NewFunction` takes the options as a raw proto whose window-ordering
    /// field is an opaque handle with no constructor, so the function is
    /// deserialized from a `FunctionProto` (which has the enum) and the signatures
    /// are then added. Both handles are pushed onto `handles`; the returned
    /// pointer is the function.
    fn new_window_ordered_function(
        &mut self,
        type_factory: u64,
        function: &FunctionDef,
        signatures: &[u64],
        handles: &mut Vec<Handle>,
    ) -> Result<u64, Error> {
        let options = function
            .options
            .encode_proto(&function.name, function.kind)?;
        // The proto `Mode` enum is one below the ABI's (it has no `__INVALID__`).
        let mode = function
            .kind
            .mode()
            .checked_sub(1)
            .ok_or_else(|| Error::Protocol("function mode has no proto value".to_owned()))?;
        let mut function_proto = Vec::new();
        pb::append_string(
            &mut function_proto,
            FIELD_FUNCTION_PROTO_NAME_PATH,
            &function.name,
        );
        pb::append_string(
            &mut function_proto,
            FIELD_FUNCTION_PROTO_GROUP,
            USER_FUNCTION_GROUP,
        );
        pb::append_int32(&mut function_proto, FIELD_FUNCTION_PROTO_MODE, mode);
        pb::append_submessage(&mut function_proto, FIELD_FUNCTION_PROTO_OPTIONS, &options);

        let (proto, handle) = self.deserialize_function(&function_proto, type_factory)?;
        for &signature in signatures {
            let mut req = pb::handle_arg(handle.ptr());
            pb::append_handle(&mut req, 2, signature);
            let resp = self.invoke(SVC_FUNCTION, MID_FUNCTION_ADD_SIGNATURE, &req)?;
            check_error(&resp)?;
        }
        let ptr = handle.ptr();
        handles.push(proto);
        handles.push(handle);
        Ok(ptr)
    }

    /// Builds an optional or repeated `FunctionArgumentType`. The ABI's argument
    /// constructors only take an occurrence *count* and `FunctionArgumentTypeOptions`
    /// has no cardinality setter, so the cardinality is carried in through
    /// `Function::Deserialize` of a one-argument `FunctionProto`, and the argument
    /// is read back from that function. The returned pointer is owned by the
    /// carrier function, which is pushed onto `handles` to keep it alive.
    fn build_cardinality_argument_type(
        &mut self,
        type_factory: u64,
        argument: &ArgumentType,
        cardinality: ArgumentCardinality,
        argument_options: &ArgumentOptions,
        relation_schema: Option<&[ColumnDef]>,
        handles: &mut Vec<Handle>,
    ) -> Result<u64, Error> {
        let function_proto =
            carrier_function_proto(argument, cardinality, argument_options, relation_schema)?;

        let (proto, function) = self.deserialize_function(&function_proto, type_factory)?;
        let mut req = pb::handle_arg(function.ptr());
        pb::append_int32(&mut req, 2, 0);
        let resp = self.invoke(SVC_FUNCTION, MID_FUNCTION_GET_SIGNATURE, &req)?;
        check_error(&resp)?;
        let signature_ptr = pb::read_handle_at_field(&resp, 1)?;
        let mut req = pb::handle_arg(signature_ptr);
        pb::append_int32(&mut req, 2, 0);
        let resp = self.invoke(
            SVC_FUNCTION_SIGNATURE,
            MID_FUNCTION_SIGNATURE_ARGUMENT,
            &req,
        )?;
        check_error(&resp)?;
        let argument_ptr = pb::read_handle_at_field(&resp, 1)?;
        if argument_ptr == 0 {
            return Err(Error::Protocol(
                "carrier function yielded a null argument".into(),
            ));
        }
        handles.push(proto);
        handles.push(function);
        Ok(argument_ptr)
    }

    /// Builds a required-once `FunctionArgumentType` for `argument`: a fixed type
    /// by its type handle, a template by its `SignatureArgumentKind`.
    fn build_argument_type(
        &mut self,
        type_factory: u64,
        argument: &ArgumentType,
    ) -> Result<Handle, Error> {
        if let ArgumentType::Fixed(ty) = argument {
            let type_handle = self.build_column_type(type_factory, ty)?;
            return self.new_function_argument_type(type_handle);
        }
        let kind = argument.template_kind()?.ok_or_else(|| {
            Error::Protocol("template argument type has no signature kind".to_owned())
        })?;
        self.new_template_argument_type(kind)
    }

    /// Builds a required-once templated `FunctionArgumentType` of `kind`
    /// (`NewFunctionArgumentType4`: kind, then occurrences).
    fn new_template_argument_type(&mut self, kind: i32) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_int32(&mut req, 1, kind);
        pb::append_int32(&mut req, 2, ARGUMENT_REQUIRED_OCCURRENCES);
        self.acquire_handle(
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_NEW_FUNCTION_ARGUMENT_TYPE_KIND,
            &req,
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_FREE_FUNCTION_ARGUMENT_TYPE,
        )
    }

    /// Wraps a type handle in a required-once `FunctionArgumentType`.
    fn new_function_argument_type(&mut self, type_handle: u64) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, type_handle);
        pb::append_int32(&mut req, 2, ARGUMENT_REQUIRED_OCCURRENCES);
        self.acquire_handle(
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_NEW_FUNCTION_ARGUMENT_TYPE,
            &req,
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_FREE_FUNCTION_ARGUMENT_TYPE,
        )
    }

    /// Builds a `FunctionSignature` from a result and argument `FunctionArgumentType`s.
    fn new_function_signature(
        &mut self,
        result_type: u64,
        argument_types: &[u64],
    ) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, result_type);
        for &argument in argument_types {
            pb::append_handle(&mut req, 2, argument);
        }
        // Field 3 (context id) is left at its proto default of 0.
        self.acquire_handle(
            SVC_FUNCTION_SIGNATURE,
            MID_NEW_FUNCTION_SIGNATURE,
            &req,
            SVC_FUNCTION_SIGNATURE,
            MID_FREE_FUNCTION_SIGNATURE,
        )
    }

    /// Builds a `FunctionSignature` carrying a `FunctionSignatureOptions`
    /// (`NewFunctionSignature2`: result, arguments, context id, options).
    fn new_function_signature_with_options(
        &mut self,
        result_type: u64,
        argument_types: &[u64],
        options: u64,
    ) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, result_type);
        for &argument in argument_types {
            pb::append_handle(&mut req, 2, argument);
        }
        pb::append_handle(&mut req, 4, options);
        self.acquire_handle(
            SVC_FUNCTION_SIGNATURE,
            MID_NEW_FUNCTION_SIGNATURE_WITH_OPTIONS,
            &req,
            SVC_FUNCTION_SIGNATURE,
            MID_FREE_FUNCTION_SIGNATURE,
        )
    }

    /// Builds a `FunctionSignatureOptions` and applies each setting through its
    /// setter (the object has no field-wise constructor).
    fn new_function_signature_options(
        &mut self,
        options: &FunctionSignatureOptions,
    ) -> Result<Handle, Error> {
        let handle = self.acquire_handle(
            SVC_FUNCTION_SIGNATURE_OPTIONS,
            MID_NEW_FUNCTION_SIGNATURE_OPTIONS,
            &[],
            SVC_FUNCTION_SIGNATURE_OPTIONS,
            MID_FREE_FUNCTION_SIGNATURE_OPTIONS,
        )?;
        let flags = [
            (
                MID_FUNCTION_SIGNATURE_OPTIONS_SET_IS_HIDDEN,
                options.is_hidden,
            ),
            (
                MID_FUNCTION_SIGNATURE_OPTIONS_SET_IS_INTERNAL,
                options.is_internal,
            ),
        ];
        for (mid, value) in flags {
            if value {
                let mut req = Vec::new();
                pb::append_handle(&mut req, 1, handle.ptr());
                pb::append_bool(&mut req, 2, value);
                let resp = self.invoke(SVC_FUNCTION_SIGNATURE_OPTIONS, mid, &req)?;
                check_error(&resp)?;
            }
        }
        for feature in &options.required_language_features {
            let mut req = Vec::new();
            pb::append_handle(&mut req, 1, handle.ptr());
            pb::append_int32(&mut req, 2, feature.feature_id());
            let resp = self.invoke(
                SVC_FUNCTION_SIGNATURE_OPTIONS,
                MID_FUNCTION_SIGNATURE_OPTIONS_ADD_REQUIRED_FEATURE,
                &req,
            )?;
            check_error(&resp)?;
        }
        Ok(handle)
    }

    /// Builds a `Function` named `name` with the given `mode`, carrying every
    /// `signatures` entry (field 4 is repeated).
    fn new_function(
        &mut self,
        function: &FunctionDef,
        signatures: &[u64],
    ) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, &function.name);
        pb::append_string(&mut req, 2, USER_FUNCTION_GROUP);
        pb::append_int32(&mut req, 3, function.kind.mode());
        for &signature in signatures {
            pb::append_handle(&mut req, 4, signature);
        }
        pb::append_submessage(&mut req, 5, &function.options.encode(function.kind));
        self.acquire_handle(
            SVC_FUNCTION,
            MID_NEW_FUNCTION,
            &req,
            SVC_FUNCTION,
            MID_FREE_FUNCTION,
        )
    }

    /// Registers `function` into `catalog` (non-owning; its name comes from the
    /// `Function` itself).
    fn register_function(&mut self, catalog: u64, function: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_handle(&mut req, 2, function);
        let resp = self.invoke(SVC_SIMPLE_CATALOG, MID_ADD_FUNCTION, &req)?;
        check_error(&resp)
    }

    /// Registers each procedure into `catalog`, pushing every wasm-side handle
    /// created along the way onto `handles` so the caller keeps them alive across
    /// the analysis (a `Procedure` references its `FunctionSignature` and
    /// argument types by raw pointer, and the catalog references it without
    /// owning it).
    fn add_procedures(
        &mut self,
        catalog: u64,
        type_factory: u64,
        procedures: &[ProcedureDef],
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        for procedure in procedures {
            self.add_procedure(catalog, type_factory, procedure, handles)?;
        }
        Ok(())
    }

    /// Builds a `Procedure` from `procedure` and registers it under its name in
    /// `catalog`. A procedure carries a `FunctionSignature` like a function; it
    /// has no expression result, so the signature's result type is an
    /// unused `INT64` placeholder and only the arguments (types and cardinalities) are
    /// meaningful.
    fn add_procedure(
        &mut self,
        catalog: u64,
        type_factory: u64,
        procedure: &ProcedureDef,
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        let result_type = self.build_column_type(type_factory, &ColumnType::Int64)?;
        let result_arg = self.new_function_argument_type(result_type)?;

        // `CALL` resolves positionally and drops names, named kinds and defaults, so
        // reject them rather than let the caller believe they take effect.
        if procedure
            .signature
            .argument_options
            .iter()
            .any(|options| !options.is_empty())
        {
            return Err(Error::Protocol(format!(
                "procedure `{}` has argument names or defaults, which CALL ignores",
                procedure.name
            )));
        }
        if !procedure.signature.options.is_default() {
            return Err(Error::Protocol(format!(
                "procedure `{}` has signature options, which CALL ignores",
                procedure.name
            )));
        }
        let argument_ptrs =
            self.build_signature_arguments(type_factory, &procedure.signature, handles)?;

        let signature = self.new_function_signature(result_arg.ptr(), &argument_ptrs)?;
        let handle = self.new_procedure(&procedure.name, signature.ptr())?;
        self.register_procedure(catalog, &procedure.name, handle.ptr())?;

        handles.push(result_arg);
        handles.push(signature);
        handles.push(handle);
        Ok(())
    }

    /// Builds a `Procedure` named `name` carrying a single `signature`. The name
    /// is passed as a one-element name path.
    fn new_procedure(&mut self, name: &str, signature: u64) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, name);
        pb::append_handle(&mut req, 2, signature);
        self.acquire_handle(
            SVC_PROCEDURE,
            MID_NEW_PROCEDURE,
            &req,
            SVC_PROCEDURE,
            MID_FREE_PROCEDURE,
        )
    }

    /// Registers `procedure` under `name` in `catalog` (non-owning).
    fn register_procedure(
        &mut self,
        catalog: u64,
        name: &str,
        procedure: u64,
    ) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, procedure);
        let resp = self.invoke(SVC_SIMPLE_CATALOG, MID_ADD_PROCEDURE_NAMED, &req)?;
        check_error(&resp)
    }

    /// Registers each external connection into `catalog`, pushing the created
    /// `SimpleConnection` handles onto `handles` so they outlive the analysis
    /// (the catalog references each connection without owning it).
    fn add_connections(
        &mut self,
        catalog: u64,
        connections: &[String],
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        for name in connections {
            let connection = self.new_simple_connection(name)?;
            self.register_connection(catalog, name, connection.ptr())?;
            handles.push(connection);
        }
        Ok(())
    }

    /// Builds a named `SimpleConnection`, returning its handle for the caller to
    /// keep alive across the analysis.
    fn new_simple_connection(&mut self, name: &str) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, name);
        self.acquire_handle(
            SVC_SIMPLE_CONNECTION,
            MID_NEW_SIMPLE_CONNECTION,
            &req,
            SVC_SIMPLE_CONNECTION,
            MID_FREE_SIMPLE_CONNECTION,
        )
    }

    /// Registers `connection` under `name` in `catalog` (non-owning).
    fn register_connection(
        &mut self,
        catalog: u64,
        name: &str,
        connection: u64,
    ) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, connection);
        let resp = self.invoke(SVC_SIMPLE_CATALOG, MID_ADD_CONNECTION_NAMED, &req)?;
        check_error(&resp)
    }

    /// Registers each named type into `catalog`. The type itself is owned by the
    /// `type_factory` (which outlives the analysis), so no handle is retained —
    /// the catalog only stores the name-to-type alias.
    fn add_types(
        &mut self,
        catalog: u64,
        type_factory: u64,
        types: &[NamedType],
    ) -> Result<(), Error> {
        for named in types {
            let type_handle = self.build_column_type(type_factory, &named.ty)?;
            self.register_type(catalog, &named.name, type_handle)?;
        }
        Ok(())
    }

    /// Registers `type_handle` under `name` in `catalog` (non-owning; the type is
    /// owned by the `TypeFactory`).
    fn register_type(&mut self, catalog: u64, name: &str, type_handle: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, type_handle);
        let resp = self.invoke(SVC_SIMPLE_CATALOG, MID_ADD_TYPE_NAMED, &req)?;
        check_error(&resp)
    }

    /// Registers each enum type into `catalog`. Each enum is materialized as a
    /// protobuf `EnumDescriptor`: a `FileDescriptorProto` carrying the enum is
    /// wire-encoded, parsed into a shared `DescriptorPool`, built, and the
    /// resulting `EnumType` is registered under the enum's name.
    ///
    /// The pool is pushed onto `handles` so it outlives the analysis: the
    /// registered `EnumType` — and any resolved output referencing it — points
    /// into the pool's descriptors, so freeing the pool early would leave those
    /// references dangling. The source `FileDescriptorProto`s are retained the
    /// same way; `BuildFile` copies them into the pool, so this is conservative
    /// rather than required.
    fn add_enums(
        &mut self,
        catalog: u64,
        type_factory: u64,
        enums: &[EnumDef],
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        if enums.is_empty() {
            return Ok(());
        }
        let pool = self.acquire_handle(
            SVC_DESCRIPTOR_POOL,
            MID_NEW_DESCRIPTOR_POOL,
            &[],
            SVC_DESCRIPTOR_POOL,
            MID_FREE_DESCRIPTOR_POOL,
        )?;
        for (index, def) in enums.iter().enumerate() {
            let fdp = self.build_enum_file(pool.ptr(), def, index)?;
            let enum_desc = self.find_enum_type(pool.ptr(), &def.name)?;
            let enum_type = self.make_enum_type(type_factory, enum_desc)?;
            self.register_type(catalog, &def.name, enum_type)?;
            handles.push(fdp);
        }
        handles.push(pool);
        Ok(())
    }

    /// Wire-encodes `def` as a single-enum `FileDescriptorProto` and builds it
    /// into `pool` so the enum becomes findable by name. Returns the source
    /// `FileDescriptorProto` handle for the caller to keep alive.
    fn build_enum_file(&mut self, pool: u64, def: &EnumDef, index: usize) -> Result<Handle, Error> {
        let bytes = encode_enum_fdp(def, index);
        self.build_file_into_pool(pool, &bytes)
    }

    /// Builds `proto_files` (each a serialized `FileDescriptorProto`) into a
    /// fresh `DescriptorPool` and records it as the pool in effect for proto type
    /// resolution, or clears that pool when there are no descriptors.
    ///
    /// The pool and source protos are pushed onto `handles` so they outlive the
    /// analysis: a resolved [`ColumnType::Proto`] points into the pool's
    /// descriptors, so freeing it early would leave those references dangling.
    fn setup_descriptor_pool(
        &mut self,
        proto_files: &[Vec<u8>],
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        self.descriptor_pool = None;
        if proto_files.is_empty() {
            return Ok(());
        }
        let pool = self.acquire_handle(
            SVC_DESCRIPTOR_POOL,
            MID_NEW_DESCRIPTOR_POOL,
            &[],
            SVC_DESCRIPTOR_POOL,
            MID_FREE_DESCRIPTOR_POOL,
        )?;
        for bytes in proto_files {
            let fdp = self.build_file_into_pool(pool.ptr(), bytes)?;
            handles.push(fdp);
        }
        self.descriptor_pool = Some(pool.ptr());
        handles.push(pool);
        Ok(())
    }

    /// Creates a `FileDescriptorProto`, parses the serialized `bytes` into it via
    /// the `MessageLite` base (rather than field-by-field setter calls), and
    /// builds it into `pool` so its descriptors become resolvable. Returns the
    /// proto handle for the caller to keep alive.
    fn build_file_into_pool(&mut self, pool: u64, bytes: &[u8]) -> Result<Handle, Error> {
        let fdp = self.acquire_handle(
            SVC_FILE_DESCRIPTOR_PROTO,
            MID_NEW_FILE_DESCRIPTOR_PROTO,
            &[],
            SVC_FILE_DESCRIPTOR_PROTO,
            MID_FREE_FILE_DESCRIPTOR_PROTO,
        )?;
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, fdp.ptr());
        pb::append_submessage(&mut req, 2, bytes);
        let resp = self.invoke(SVC_MESSAGE_LITE, MID_PARSE_FROM_STRING, &req)?;
        check_error(&resp)?;
        if !pb::read_bool_at_field(&resp, 1)? {
            return Err(Error::Protocol(
                "ParseFromString rejected the descriptor".into(),
            ));
        }
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, pool);
        pb::append_handle(&mut req, 2, fdp.ptr());
        let resp = self.invoke(SVC_DESCRIPTOR_POOL, MID_BUILD_FILE, &req)?;
        check_error(&resp)?;
        if pb::read_handle_at_field(&resp, 1)? == 0 {
            return Err(Error::Protocol("BuildFile returned null".into()));
        }
        Ok(fdp)
    }

    /// Looks up an enum `EnumDescriptor` by its full name in `pool`.
    fn find_enum_type(&mut self, pool: u64, name: &str) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, pool);
        pb::append_string(&mut req, 2, name);
        let resp = self.invoke(SVC_DESCRIPTOR_POOL, MID_FIND_ENUM_TYPE_BY_NAME, &req)?;
        check_error(&resp)?;
        let ptr = pb::read_handle_at_field(&resp, 1)?;
        if ptr == 0 {
            return Err(Error::Protocol(format!("enum type {name} not found")));
        }
        Ok(ptr)
    }

    /// Builds the `EnumType` for `enum_desc`. The resulting type is owned by the
    /// `type_factory`, so the caller retains no handle for it. The handle is read
    /// from response field 2 (field 1 carries the abstract type-node variant).
    fn make_enum_type(&mut self, type_factory: u64, enum_desc: u64) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, type_factory);
        pb::append_handle(&mut req, 2, enum_desc);
        let resp = self.invoke(SVC_TYPE_FACTORY, MID_MAKE_ENUM_TYPE, &req)?;
        check_error(&resp)?;
        let ptr = pb::read_handle_at_field(&resp, 2)?;
        if ptr == 0 {
            return Err(Error::Protocol("MakeEnumType returned null".into()));
        }
        Ok(ptr)
    }

    /// Looks up a protobuf message `Descriptor` by its full name in `pool`.
    fn find_message_type(&mut self, pool: u64, name: &str) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, pool);
        pb::append_string(&mut req, 2, name);
        let resp = self.invoke(SVC_DESCRIPTOR_POOL, MID_FIND_MESSAGE_TYPE_BY_NAME, &req)?;
        check_error(&resp)?;
        let ptr = pb::read_handle_at_field(&resp, 1)?;
        if ptr == 0 {
            return Err(Error::Protocol(format!("proto type {name} not found")));
        }
        Ok(ptr)
    }

    /// Builds the `ProtoType` for `message`. The resulting type is owned by the
    /// `type_factory`, so the caller retains no handle for it. The handle is read
    /// from response field 2 (field 1 carries the abstract type-node variant).
    fn make_proto_type(&mut self, type_factory: u64, message: u64) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, type_factory);
        pb::append_handle(&mut req, 2, message);
        let resp = self.invoke(SVC_TYPE_FACTORY, MID_MAKE_PROTO_TYPE, &req)?;
        check_error(&resp)?;
        let ptr = pb::read_handle_at_field(&resp, 2)?;
        if ptr == 0 {
            return Err(Error::Protocol("MakeProtoType returned null".into()));
        }
        Ok(ptr)
    }

    /// Registers each property graph into `catalog`. Each graph's handle (and
    /// the input `SimpleTable` handles backing its node tables) is pushed onto
    /// `handles` so it outlives the analysis: the resolved output points into
    /// them.
    fn add_property_graphs(
        &mut self,
        catalog: u64,
        type_factory: u64,
        graphs: &[PropertyGraphDef],
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        for graph in graphs {
            self.add_property_graph(catalog, type_factory, graph, handles)?;
        }
        Ok(())
    }

    /// Assembles a `SimplePropertyGraph` from `graph` — its node and edge tables,
    /// the labels they expose, and the property declarations/definitions backing
    /// those labels — and registers it into `catalog` under its name.
    ///
    /// Each `Add*` on the graph transfers ownership, so the graph owns its
    /// labels, node/edge tables, and property declarations (and an element table
    /// owns its property definitions); freeing the graph reclaims them all. The
    /// catalog only references the graph (`AddPropertyGraph2` is non-owning), so
    /// the graph handle — and each element table's input `SimpleTable`, which the
    /// table references rather than owns — are kept alive on `handles` until the
    /// analysis completes.
    ///
    /// Node tables are built first so their handles are available for edge
    /// tables' source/destination references (an edge references a node table
    /// non-owningly, and the reference stays valid after `AddNodeTable` hands the
    /// node table to the graph).
    fn add_property_graph(
        &mut self,
        catalog: u64,
        type_factory: u64,
        graph: &PropertyGraphDef,
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        let graph_handle = self.new_property_graph(&graph.name)?;
        let mut declarations = HashMap::new();
        let mut node_ptrs = Vec::with_capacity(graph.node_tables.len());
        for node in &graph.node_tables {
            let node_ptr = self.add_graph_node_table(
                graph_handle.ptr(),
                type_factory,
                &graph.name,
                node,
                &mut declarations,
                handles,
            )?;
            node_ptrs.push((node.name.as_str(), node_ptr));
        }
        for edge in &graph.edge_tables {
            self.add_graph_edge_table(
                graph_handle.ptr(),
                type_factory,
                &graph.name,
                edge,
                &node_ptrs,
                &mut declarations,
                handles,
            )?;
        }
        self.register_property_graph(catalog, &graph.name, graph_handle.ptr())?;
        handles.push(graph_handle);
        Ok(())
    }

    /// Builds an empty `SimplePropertyGraph` whose name path is the single
    /// element `name`, for the caller to populate and keep alive.
    fn new_property_graph(&mut self, name: &str) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, name); // single-element name path
        self.acquire_handle(
            SVC_SIMPLE_PROPERTY_GRAPH,
            MID_NEW_SIMPLE_PROPERTY_GRAPH,
            &req,
            SVC_SIMPLE_PROPERTY_GRAPH,
            MID_FREE_SIMPLE_PROPERTY_GRAPH,
        )
    }

    /// Builds one node table into `graph`: its input `SimpleTable`, the labels
    /// it exposes (with their property declarations and definitions), and the
    /// node table itself. The input table handle is pushed onto `handles` (the
    /// node table references it non-owningly, so it must outlive the analysis);
    /// every other object is transferred into and owned by `graph`. Returns the
    /// node table handle so an edge table can reference it.
    fn add_graph_node_table(
        &mut self,
        graph: u64,
        type_factory: u64,
        graph_name: &str,
        node: &GraphNodeTableDef,
        declarations: &mut PropertyDeclarations,
        handles: &mut Vec<Handle>,
    ) -> Result<u64, Error> {
        let input = self.add_input_table(type_factory, &node.name, &node.columns)?;
        let (label_ptrs, definition_ptrs) =
            self.build_graph_labels(graph, type_factory, graph_name, &node.labels, declarations)?;
        let node_ptr = self.new_graph_node_table(
            &node.name,
            graph_name,
            input.ptr(),
            &node.key_columns,
            &label_ptrs,
            &definition_ptrs,
        )?;
        self.register_graph_node_table(graph, node_ptr)?;
        handles.push(input);
        Ok(node_ptr)
    }

    /// Builds one edge table into `graph`, mirroring
    /// [`add_graph_node_table`](Self::add_graph_node_table) but additionally
    /// pinning each edge to its source and destination node tables via
    /// references looked up in `node_ptrs` (name → node table handle).
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors add_graph_node_table plus the node references the edge needs"
    )]
    fn add_graph_edge_table(
        &mut self,
        graph: u64,
        type_factory: u64,
        graph_name: &str,
        edge: &GraphEdgeTableDef,
        node_ptrs: &[(&str, u64)],
        declarations: &mut PropertyDeclarations,
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        let input = self.add_input_table(type_factory, &edge.name, &edge.columns)?;
        let (label_ptrs, definition_ptrs) =
            self.build_graph_labels(graph, type_factory, graph_name, &edge.labels, declarations)?;
        let source = self.new_graph_node_reference(&edge.source, node_ptrs)?;
        let destination = self.new_graph_node_reference(&edge.destination, node_ptrs)?;
        let edge_ptr = self.new_graph_edge_table(
            &edge.name,
            graph_name,
            input.ptr(),
            &edge.key_columns,
            &label_ptrs,
            &definition_ptrs,
            source,
            destination,
        )?;
        self.register_graph_edge_table(graph, edge_ptr)?;
        handles.push(input);
        Ok(())
    }

    /// Builds the property declarations, definitions, and labels for a graph
    /// element table (node or edge). Each declaration and label is added to (and
    /// owned by) `graph`; the returned label handles are referenced by the
    /// element table and the returned definition handles are transferred into it.
    fn build_graph_labels(
        &mut self,
        graph: u64,
        type_factory: u64,
        graph_name: &str,
        labels: &[GraphLabelDef],
        declarations: &mut PropertyDeclarations,
    ) -> Result<(Vec<u64>, Vec<u64>), Error> {
        let mut label_ptrs = Vec::with_capacity(labels.len());
        let mut definition_ptrs =
            Vec::with_capacity(labels.iter().map(|label| label.properties.len()).sum());
        for label in labels {
            let mut declaration_ptrs = Vec::with_capacity(label.properties.len());
            for property in &label.properties {
                // The guest aborts when a second declaration of a property name
                // reaches an element table, so one declaration is shared by every
                // label that exposes the property.
                let declaration = match declarations.get(&property.name.to_ascii_lowercase()) {
                    Some((declared_ty, declaration)) if *declared_ty == property.ty => *declaration,
                    Some(_) => {
                        return Err(Error::Protocol(format!(
                            "property `{}` is declared with different types in graph `{graph_name}`",
                            property.name
                        )));
                    }
                    None => {
                        let property_type = self.build_column_type(type_factory, &property.ty)?;
                        let declaration = self.new_graph_property_declaration(
                            &property.name,
                            graph_name,
                            property_type,
                        )?;
                        self.register_property_declaration(graph, declaration)?;
                        declarations.insert(
                            property.name.to_ascii_lowercase(),
                            (property.ty.clone(), declaration),
                        );
                        declaration
                    }
                };
                let definition =
                    self.new_graph_property_definition(declaration, &property.value_sql)?;
                declaration_ptrs.push(declaration);
                definition_ptrs.push(definition);
            }
            let label_ptr =
                self.new_graph_element_label(&label.name, graph_name, &declaration_ptrs)?;
            self.register_graph_label(graph, label_ptr)?;
            label_ptrs.push(label_ptr);
        }
        Ok((label_ptrs, definition_ptrs))
    }

    /// Builds a `SimpleGraphNodeTableReference` pinning an edge endpoint to the
    /// node table named by `reference`, matching the edge's columns against the
    /// node's. The returned raw handle is transferred into an edge table.
    fn new_graph_node_reference(
        &mut self,
        reference: &GraphNodeReferenceDef,
        node_ptrs: &[(&str, u64)],
    ) -> Result<u64, Error> {
        let node_table = node_ptrs
            .iter()
            .find(|(name, _)| *name == reference.node_table)
            .map(|(_, ptr)| *ptr)
            .ok_or_else(|| {
                Error::Protocol(format!(
                    "edge references unknown node table {}",
                    reference.node_table
                ))
            })?;
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, node_table);
        append_column_indices(&mut req, 2, &reference.edge_columns)?;
        append_column_indices(&mut req, 3, &reference.node_columns)?;
        self.new_handle(
            SVC_GRAPH_NODE_TABLE_REFERENCE,
            MID_NEW_GRAPH_NODE_TABLE_REFERENCE,
            &req,
        )
    }

    /// Builds a standalone `SimpleTable` named `name` with `columns` to back a
    /// node table's input schema. Unlike [`add_table`](Self::add_table) it is not
    /// registered in the catalog — it exists only as the node table's data
    /// source — so the caller keeps its handle alive across the analysis.
    fn add_input_table(
        &mut self,
        type_factory: u64,
        name: &str,
        columns: &[ColumnDef],
    ) -> Result<Handle, Error> {
        let mut table_req = Vec::new();
        pb::append_string(&mut table_req, 1, name);
        pb::append_uint64(&mut table_req, 2, 0); // serialization id (unused)
        let handle = self.acquire_handle(
            SVC_SIMPLE_TABLE,
            MID_NEW_SIMPLE_TABLE,
            &table_req,
            SVC_SIMPLE_TABLE,
            MID_FREE_SIMPLE_TABLE,
        )?;
        self.add_columns(handle.ptr(), type_factory, name, columns)?;
        Ok(handle)
    }

    /// Builds a `SimpleGraphPropertyDeclaration` named `property` of type
    /// `property_type`; the returned raw handle is transferred into the graph by
    /// [`register_property_declaration`](Self::register_property_declaration).
    fn new_graph_property_declaration(
        &mut self,
        property: &str,
        graph_name: &str,
        property_type: u64,
    ) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, property);
        pb::append_string(&mut req, 2, graph_name); // single-element graph name path
        pb::append_handle(&mut req, 3, property_type);
        self.new_handle(
            SVC_GRAPH_PROPERTY_DECLARATION,
            MID_NEW_GRAPH_PROPERTY_DECLARATION,
            &req,
        )
    }

    /// Adds `declaration` to `graph` (`AddPropertyDeclaration`, transferring
    /// ownership).
    fn register_property_declaration(&mut self, graph: u64, declaration: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, graph);
        pb::append_handle(&mut req, 2, declaration);
        let resp = self.invoke(
            SVC_SIMPLE_PROPERTY_GRAPH,
            MID_ADD_GRAPH_PROPERTY_DECLARATION,
            &req,
        )?;
        check_error(&resp)
    }

    /// Builds a `SimpleGraphPropertyDefinition` binding `declaration` to the SQL
    /// expression `value_sql`, evaluated over the element (node or edge) table's
    /// input columns. The returned raw handle is transferred into an element
    /// table's property definitions.
    fn new_graph_property_definition(
        &mut self,
        declaration: u64,
        value_sql: &str,
    ) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, declaration);
        pb::append_string(&mut req, 2, value_sql);
        self.new_handle(
            SVC_GRAPH_PROPERTY_DEFINITION,
            MID_NEW_GRAPH_PROPERTY_DEFINITION,
            &req,
        )
    }

    /// Builds a `SimpleGraphElementLabel` named `label` exposing the properties
    /// declared by `declarations`; the returned raw handle is transferred into
    /// the graph by [`register_graph_label`](Self::register_graph_label).
    fn new_graph_element_label(
        &mut self,
        label: &str,
        graph_name: &str,
        declarations: &[u64],
    ) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, label);
        pb::append_string(&mut req, 2, graph_name); // single-element graph name path
        for &declaration in declarations {
            pb::append_handle(&mut req, 3, declaration);
        }
        self.new_handle(SVC_GRAPH_ELEMENT_LABEL, MID_NEW_GRAPH_ELEMENT_LABEL, &req)
    }

    /// Adds `label` to `graph` (`AddLabel`, transferring ownership).
    fn register_graph_label(&mut self, graph: u64, label: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, graph);
        pb::append_handle(&mut req, 2, label);
        let resp = self.invoke(SVC_SIMPLE_PROPERTY_GRAPH, MID_ADD_GRAPH_LABEL, &req)?;
        check_error(&resp)
    }

    /// Builds a `SimpleGraphNodeTable` over the `input` table, keyed by
    /// `key_columns` (indices into the input schema), exposing `labels` and
    /// defining `definitions`. The returned raw handle is transferred into the
    /// graph by [`register_graph_node_table`](Self::register_graph_node_table).
    fn new_graph_node_table(
        &mut self,
        name: &str,
        graph_name: &str,
        input: u64,
        key_columns: &[u32],
        labels: &[u64],
        definitions: &[u64],
    ) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, name);
        pb::append_string(&mut req, 2, graph_name); // single-element graph name path
        pb::append_handle(&mut req, 3, input);
        append_column_indices(&mut req, 4, key_columns)?;
        for &label in labels {
            pb::append_handle(&mut req, 5, label);
        }
        for &definition in definitions {
            pb::append_handle(&mut req, 6, definition);
        }
        // Fields 7 (dynamic label) and 8 (dynamic properties) are left absent.
        self.new_handle(SVC_GRAPH_NODE_TABLE, MID_NEW_GRAPH_NODE_TABLE, &req)
    }

    /// Adds `node_table` to `graph` (`AddNodeTable`, transferring ownership).
    fn register_graph_node_table(&mut self, graph: u64, node_table: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, graph);
        pb::append_handle(&mut req, 2, node_table);
        let resp = self.invoke(SVC_SIMPLE_PROPERTY_GRAPH, MID_ADD_GRAPH_NODE_TABLE, &req)?;
        check_error(&resp)
    }

    /// Builds a `SimpleGraphEdgeTable` over the `input` table, keyed by
    /// `key_columns`, exposing `labels`, defining `definitions`, and connecting
    /// `source` to `destination` (both `SimpleGraphNodeTableReference` handles,
    /// transferred into the edge table). The returned raw handle is transferred
    /// into the graph by
    /// [`register_graph_edge_table`](Self::register_graph_edge_table).
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the SimpleGraphEdgeTable constructor's fields directly"
    )]
    fn new_graph_edge_table(
        &mut self,
        name: &str,
        graph_name: &str,
        input: u64,
        key_columns: &[u32],
        labels: &[u64],
        definitions: &[u64],
        source: u64,
        destination: u64,
    ) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, name);
        pb::append_string(&mut req, 2, graph_name); // single-element graph name path
        pb::append_handle(&mut req, 3, input);
        append_column_indices(&mut req, 4, key_columns)?;
        for &label in labels {
            pb::append_handle(&mut req, 5, label);
        }
        for &definition in definitions {
            pb::append_handle(&mut req, 6, definition);
        }
        pb::append_handle(&mut req, 7, source);
        pb::append_handle(&mut req, 8, destination);
        // Fields 9 (dynamic label) and 10 (dynamic properties) are left absent.
        self.new_handle(SVC_GRAPH_EDGE_TABLE, MID_NEW_GRAPH_EDGE_TABLE, &req)
    }

    /// Adds `edge_table` to `graph` (`AddEdgeTable`, transferring ownership).
    fn register_graph_edge_table(&mut self, graph: u64, edge_table: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, graph);
        pb::append_handle(&mut req, 2, edge_table);
        let resp = self.invoke(SVC_SIMPLE_PROPERTY_GRAPH, MID_ADD_GRAPH_EDGE_TABLE, &req)?;
        check_error(&resp)
    }

    /// Registers `graph` into `catalog` under `name` (`AddPropertyGraph2`,
    /// non-owning: the catalog references the graph without freeing it).
    fn register_property_graph(
        &mut self,
        catalog: u64,
        name: &str,
        graph: u64,
    ) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, graph);
        let resp = self.invoke(SVC_SIMPLE_CATALOG, MID_ADD_PROPERTY_GRAPH_NAMED, &req)?;
        check_error(&resp)
    }

    /// Registers each table-valued function into `catalog`, returning the created
    /// handles so the caller keeps them alive across the analysis.
    fn add_table_functions(
        &mut self,
        catalog: u64,
        type_factory: u64,
        table_functions: &[TvfDef],
    ) -> Result<Vec<Handle>, Error> {
        // Each TVF contributes at least its relation, result argument, signature,
        // and the TVF object itself (the Vec grows past this hint as arguments add
        // their own, and carrier, handles).
        let mut handles = Vec::with_capacity(table_functions.len().saturating_mul(4));
        for tvf in table_functions {
            self.add_table_function(catalog, type_factory, tvf, &mut handles)?;
        }
        Ok(handles)
    }

    /// Builds a fixed-output-schema TVF from `tvf` and registers it into
    /// `catalog`. Every acquired handle is pushed onto `handles` so it outlives
    /// the analysis (the TVF references its signature and relation by raw
    /// pointer, so they must not be freed before the `AnalyzerOutput`).
    fn add_table_function(
        &mut self,
        catalog: u64,
        type_factory: u64,
        tvf: &TvfDef,
        handles: &mut Vec<Handle>,
    ) -> Result<(), Error> {
        let relation = self.new_tvf_relation(type_factory, &tvf.columns)?;
        // A fixed-output-schema TVF carries its result columns in the relation,
        // so the signature's result is an unconstrained relation type.
        let result_arg = self.new_any_relation_argument_type()?;

        let count = tvf.arguments.len();
        if !tvf.cardinalities.is_empty() && tvf.cardinalities.len() != count {
            return Err(Error::Protocol(format!(
                "table function `{}` has {count} arguments but {} cardinalities",
                tvf.name,
                tvf.cardinalities.len()
            )));
        }
        if !tvf.argument_options.is_empty() && tvf.argument_options.len() != count {
            return Err(Error::Protocol(format!(
                "table function `{}` has {count} arguments but {} argument options",
                tvf.name,
                tvf.argument_options.len()
            )));
        }
        let no_options = ArgumentOptions::default();
        let mut argument_ptrs = Vec::with_capacity(count);
        for (index, argument) in tvf.arguments.iter().enumerate() {
            let cardinality = tvf.cardinalities.get(index).copied().unwrap_or_default();
            let options = tvf.argument_options.get(index).unwrap_or(&no_options);
            validate_argument_options(index, cardinality, options)?;
            validate_tvf_argument(index, argument, cardinality, options)?;
            let plain = cardinality == ArgumentCardinality::Required && options.is_empty();
            let argument_ptr = match argument {
                TvfArgument::Scalar(ty) if plain => {
                    let argument_type = self.build_column_type(type_factory, ty)?;
                    keep_alive(handles, self.new_function_argument_type(argument_type)?)
                }
                // Already owned by a handle pushed onto `handles`.
                TvfArgument::Scalar(ty) => self.build_cardinality_argument_type(
                    type_factory,
                    &ArgumentType::Fixed(ty.clone()),
                    cardinality,
                    options,
                    None,
                    handles,
                )?,
                TvfArgument::AnyRelation if plain => {
                    keep_alive(handles, self.new_any_relation_argument_type()?)
                }
                TvfArgument::AnyRelation => {
                    let argument_arg = self.build_relation_with_options(
                        type_factory,
                        cardinality,
                        options,
                        None,
                        handles,
                    )?;
                    keep_alive(handles, argument_arg)
                }
                TvfArgument::Relation(columns) if !plain => {
                    let argument_arg = self.build_relation_with_options(
                        type_factory,
                        cardinality,
                        options,
                        Some(columns),
                        handles,
                    )?;
                    keep_alive(handles, argument_arg)
                }
                TvfArgument::Relation(columns) => {
                    // The input schema is itself a TVFRelation the argument type
                    // references, so keep it alive alongside the argument.
                    let relation = self.new_tvf_relation(type_factory, columns)?;
                    let argument_arg =
                        self.new_relation_with_schema_argument_type(relation.ptr())?;
                    handles.push(relation);
                    keep_alive(handles, argument_arg)
                }
            };
            argument_ptrs.push(argument_ptr);
        }

        let signature = self.new_function_signature(result_arg.ptr(), &argument_ptrs)?;
        let handle =
            self.new_fixed_output_schema_tvf(&tvf.name, signature.ptr(), relation.ptr())?;
        self.register_table_function(catalog, &tvf.name, handle.ptr())?;

        handles.push(relation);
        handles.push(result_arg);
        handles.push(signature);
        handles.push(handle);
        Ok(())
    }

    /// Builds an optional and/or named relation argument: `AnyRelation`, or a
    /// relation with `relation_schema` (required and named only; see
    /// [`validate_tvf_argument`]). A relation argument cannot go through
    /// `Function::Deserialize` (it traps), so the cardinality, name and schema are
    /// carried by a scalar placeholder argument, whose options are then
    /// transplanted onto a relation-kind argument.
    fn build_relation_with_options(
        &mut self,
        type_factory: u64,
        cardinality: ArgumentCardinality,
        options: &ArgumentOptions,
        relation_schema: Option<&[ColumnDef]>,
        handles: &mut Vec<Handle>,
    ) -> Result<Handle, Error> {
        let placeholder = self.build_cardinality_argument_type(
            type_factory,
            &ArgumentType::Fixed(ColumnType::Int64),
            cardinality,
            options,
            relation_schema,
            handles,
        )?;
        let resp = self.invoke(
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_FUNCTION_ARGUMENT_TYPE_OPTIONS,
            &pb::handle_arg(placeholder),
        )?;
        check_error(&resp)?;
        // Non-owning: the placeholder (kept alive in `handles`) owns the options.
        let options_ptr = pb::read_handle_at_field(&resp, 1)?;
        let mut req = Vec::new();
        pb::append_int32(&mut req, 1, ARG_TYPE_RELATION);
        pb::append_handle(&mut req, 2, options_ptr);
        pb::append_int32(&mut req, 3, ARGUMENT_UNSPECIFIED_OCCURRENCES);
        self.acquire_handle(
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_NEW_FUNCTION_ARGUMENT_TYPE_KIND_OPTIONS,
            &req,
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_FREE_FUNCTION_ARGUMENT_TYPE,
        )
    }

    /// Builds a `TVFRelation` output schema from `columns`, each contributing a
    /// named column carrying its type handle.
    fn new_tvf_relation(
        &mut self,
        type_factory: u64,
        columns: &[ColumnDef],
    ) -> Result<Handle, Error> {
        let mut req = Vec::new();
        for column in columns {
            let type_handle = self.build_column_type(type_factory, &column.ty)?;
            let mut column_msg = Vec::new();
            pb::append_string(&mut column_msg, FIELD_TVF_COLUMN_NAME, &column.name);
            pb::append_handle(&mut column_msg, FIELD_TVF_COLUMN_TYPE, type_handle);
            pb::append_submessage(&mut req, 1, &column_msg);
        }
        self.acquire_handle(
            SVC_TVF_RELATION,
            MID_NEW_TVF_RELATION,
            &req,
            SVC_TVF_RELATION,
            MID_FREE_TVF_RELATION,
        )
    }

    /// Builds a `FunctionArgumentType` accepting any relation, used as a TVF
    /// signature's result type and for `AnyRelation` table arguments.
    fn new_any_relation_argument_type(&mut self) -> Result<Handle, Error> {
        self.acquire_handle(
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_NEW_FUNCTION_ARGUMENT_TYPE_ANY_RELATION,
            &[],
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_FREE_FUNCTION_ARGUMENT_TYPE,
        )
    }

    /// Builds a `FunctionArgumentType` accepting a relation whose schema is
    /// exactly `relation` (extra input columns are not allowed).
    fn new_relation_with_schema_argument_type(&mut self, relation: u64) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, relation);
        pb::append_bool(&mut req, 2, false); // extra_relation_input_columns_allowed
        self.acquire_handle(
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_NEW_FUNCTION_ARGUMENT_TYPE_RELATION_WITH_SCHEMA,
            &req,
            SVC_FUNCTION_ARGUMENT_TYPE,
            MID_FREE_FUNCTION_ARGUMENT_TYPE,
        )
    }

    /// Builds a `FixedOutputSchemaTVF` named `name`, carrying a single
    /// `signature` and the `relation` describing its output columns.
    fn new_fixed_output_schema_tvf(
        &mut self,
        name: &str,
        signature: u64,
        relation: u64,
    ) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, name); // single-element function name path
        pb::append_handle(&mut req, 2, signature); // single-element signatures list
        pb::append_handle(&mut req, 3, relation); // result schema
        // Field 4 (options) is left absent, keeping the defaults.
        self.acquire_handle(
            SVC_FIXED_OUTPUT_SCHEMA_TVF,
            MID_NEW_FIXED_OUTPUT_SCHEMA_TVF,
            &req,
            SVC_FIXED_OUTPUT_SCHEMA_TVF,
            MID_FREE_FIXED_OUTPUT_SCHEMA_TVF,
        )
    }

    /// Registers `tvf` into `catalog` under `name` (non-owning).
    fn register_table_function(&mut self, catalog: u64, name: &str, tvf: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, tvf);
        let resp = self.invoke(
            SVC_SIMPLE_CATALOG,
            MID_ADD_TABLE_VALUED_FUNCTION_NAMED,
            &req,
        )?;
        check_error(&resp)
    }

    /// Registers each named constant into `catalog`, returning the created
    /// `Value` and `SimpleConstant` handles so the caller keeps them alive across
    /// the analysis.
    fn add_constants(
        &mut self,
        catalog: u64,
        constants: &[ConstantDef],
    ) -> Result<Vec<Handle>, Error> {
        let mut handles = Vec::with_capacity(constants.len().saturating_mul(2));
        for constant in constants {
            let value = self.new_value(&constant.value)?;
            let simple = self.new_simple_constant(&constant.name, value.ptr())?;
            self.register_constant(catalog, &constant.name, simple.ptr())?;
            handles.push(value);
            handles.push(simple);
        }
        Ok(handles)
    }

    /// Builds a typed scalar `Value` from `value`.
    fn new_value(&mut self, value: &ConstantValue) -> Result<Handle, Error> {
        let mut req = Vec::new();
        let mid = match *value {
            ConstantValue::Int64(v) => {
                pb::append_int64(&mut req, 1, v);
                MID_NEW_VALUE_INT64
            }
            ConstantValue::Double(v) => {
                pb::append_double(&mut req, 1, v);
                MID_NEW_VALUE_DOUBLE
            }
            ConstantValue::Bool(v) => {
                pb::append_bool(&mut req, 1, v);
                MID_NEW_VALUE_BOOL
            }
            ConstantValue::String(ref v) => {
                pb::append_string(&mut req, 1, v);
                MID_NEW_VALUE_STRING
            }
        };
        self.acquire_handle(SVC_VALUE, mid, &req, SVC_VALUE, MID_FREE_VALUE)
    }

    /// Builds a `SimpleConstant` named `name` carrying `value`.
    fn new_simple_constant(&mut self, name: &str, value: u64) -> Result<Handle, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, name);
        pb::append_handle(&mut req, 2, value);
        self.acquire_handle(
            SVC_SIMPLE_CONSTANT,
            MID_NEW_SIMPLE_CONSTANT,
            &req,
            SVC_SIMPLE_CONSTANT,
            MID_FREE_SIMPLE_CONSTANT,
        )
    }

    /// Registers `constant` into `catalog` under `name` (non-owning).
    fn register_constant(&mut self, catalog: u64, name: &str, constant: u64) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, constant);
        let resp = self.invoke(SVC_SIMPLE_CATALOG, MID_ADD_CONSTANT_NAMED, &req)?;
        check_error(&resp)
    }

    /// Declares each typed query parameter on the `AnalyzerOptions`. The parameter
    /// types are owned by `type_factory` (which outlives the analysis), so no
    /// handles need to be retained here.
    fn add_query_parameters(
        &mut self,
        options: u64,
        type_factory: u64,
        parameters: &[QueryParameter],
    ) -> Result<(), Error> {
        for parameter in parameters {
            let type_handle = self.build_column_type(type_factory, &parameter.ty)?;
            self.add_query_parameter(options, &parameter.name, type_handle)?;
        }
        Ok(())
    }

    /// Declares each named expression column on the `AnalyzerOptions`, making it
    /// resolvable by its bare name in the analyzed SQL. The column types are owned
    /// by `type_factory` (which outlives the analysis), so no handles need to be
    /// retained here.
    fn add_expression_columns(
        &mut self,
        options: u64,
        type_factory: u64,
        columns: &[ColumnDef],
    ) -> Result<(), Error> {
        for column in columns {
            let type_handle = self.build_column_type(type_factory, &column.ty)?;
            self.add_expression_column(options, &column.name, type_handle)?;
        }
        Ok(())
    }

    /// Declares a single expression column named `name` of type `type_handle` on
    /// `options`.
    fn add_expression_column(
        &mut self,
        options: u64,
        name: &str,
        type_handle: u64,
    ) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, options);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, type_handle);
        let resp = self.invoke(SVC_ANALYZER_OPTIONS, MID_ADD_EXPRESSION_COLUMN, &req)?;
        check_error(&resp)
    }

    /// Declares a single named query parameter of type `type_handle` on `options`.
    fn add_query_parameter(
        &mut self,
        options: u64,
        name: &str,
        type_handle: u64,
    ) -> Result<(), Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, options);
        pb::append_string(&mut req, 2, name);
        pb::append_handle(&mut req, 3, type_handle);
        let resp = self.invoke(SVC_ANALYZER_OPTIONS, MID_ADD_QUERY_PARAMETER, &req)?;
        check_error(&resp)
    }

    /// Registers `GoogleSQL`'s builtin functions and types (with default language
    /// options) into `catalog`, so operators like `+` and standard functions
    /// resolve during analysis.
    fn add_builtin_functions(&mut self, catalog: u64) -> Result<(), Error> {
        // Enable the maximum language feature set so builtins match the features
        // the parser and analyzer accept (e.g. the `QUALIFY` clause).
        let language = self.language_options()?;
        self.add_builtins_with_language(catalog, language)
    }

    /// Invokes `AddBuiltinFunctionsAndTypes` with a `BuiltinFunctionOptions`
    /// built from the given `LanguageOptions` handle.
    fn add_builtins_with_language(&mut self, catalog: u64, language: u64) -> Result<(), Error> {
        let mut builtin_options = Vec::new();
        pb::append_handle(
            &mut builtin_options,
            FIELD_BUILTIN_OPTIONS_LANGUAGE,
            language,
        );

        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, catalog);
        pb::append_submessage(&mut req, 2, &builtin_options);

        let resp = self.invoke(
            SVC_SIMPLE_CATALOG,
            MID_ADD_BUILTIN_FUNCTIONS_AND_TYPES,
            &req,
        )?;
        check_error(&resp)
    }

    /// Invokes the analyzer entry point named by `call.mid` (`AnalyzeStatement`
    /// or `AnalyzeExpression`), runs `extract` on the resolved output, then
    /// releases the resulting `AnalyzerOutput` handle. Both entry points share the
    /// same request shape (sql, options, catalog, type factory) and return an
    /// `AnalyzerOutput` in field 2.
    fn analyze<T>(
        &mut self,
        sql: &str,
        call: AnalyzerCall,
        catalog: u64,
        type_factory: u64,
        extract: impl FnOnce(&mut Self, u64) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut req = Vec::new();
        pb::append_string(&mut req, 1, sql);
        pb::append_handle(&mut req, 2, call.options);
        pb::append_handle(&mut req, 3, catalog);
        pb::append_handle(&mut req, 4, type_factory);
        let resp = self.invoke(SVC_ANALYZER, call.mid, &req)?;
        check_error(&resp)?;

        let output_ptr = pb::read_handle_at_field(&resp, 2)?;
        if output_ptr == 0 {
            return extract(self, 0);
        }

        // Run the extractor while the output (and the catalog/type factory that
        // own its nodes and types) is still alive; any nodes it visits are
        // borrowed pointers into that tree, so none are freed here.
        //
        // An owned `AnalyzerOutput` (statement/expression analysis) is registered
        // for a free by the top-level flush. `AnalyzeType` instead returns a
        // `Type` borrowed from the still-live type factory, so its handle is
        // passed through without a free.
        if call.frees_output {
            let output =
                self.register_free(SVC_ANALYZER_OUTPUT, MID_FREE_ANALYZER_OUTPUT, output_ptr);
            extract(self, output.ptr())
        } else {
            extract(self, output_ptr)
        }
    }

    /// Analyzes each statement of a possibly multi-statement `sql` in turn via
    /// `AnalyzeNextStatement`, running `extract` on each statement's
    /// `AnalyzerOutput` and collecting the results.
    ///
    /// A `ParseResumeLocation` carries the byte offset between calls; each call
    /// advances it past one statement (and its separating semicolon). The loop
    /// stops once the resume location reaches the end of the input or a call
    /// yields no statement (only trailing whitespace or comments remain). Each
    /// statement's owned `AnalyzerOutput` is freed after its extractor runs. A
    /// statement that fails analysis surfaces its error and ends the run.
    fn analyze_each<T>(
        &mut self,
        sql: &str,
        call: AnalyzerCall,
        catalog: u64,
        type_factory: u64,
        mut extract: impl FnMut(&mut Self, u64) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        // `AnalyzeNextStatement` errors if asked to parse a stretch of only
        // whitespace, so the loop stops once the offset reaches the last
        // non-whitespace byte. The resume location still gets the full input for
        // correct byte offsets; only the termination bound is trimmed.
        let effective_len = i32::try_from(sql.trim_end().len())
            .map_err(|_| Error::Protocol("sql too long".into()))?;
        let mut resume_req = Vec::new();
        pb::append_string(&mut resume_req, 1, sql);
        let resume = self.acquire_handle(
            SVC_PARSE_RESUME_LOCATION,
            MID_NEW_RESUME_LOCATION_FROM_STRING,
            &resume_req,
            SVC_PARSE_RESUME_LOCATION,
            MID_FREE_RESUME_LOCATION,
        )?;

        let mut results = Vec::new();
        loop {
            let position = self.resume_byte_position(resume.ptr())?;
            // Nothing left to parse once the offset reaches the trailing
            // whitespace after the last statement.
            if position >= effective_len {
                break;
            }
            let output_ptr =
                self.analyze_next_statement(resume.ptr(), call.options, catalog, type_factory)?;
            // A null output with an OK status means only trailing whitespace or
            // comments followed the last statement, so the script is exhausted.
            if output_ptr == 0 {
                break;
            }
            let output =
                self.register_free(SVC_ANALYZER_OUTPUT, MID_FREE_ANALYZER_OUTPUT, output_ptr);
            results.push(extract(self, output.ptr())?);
            // The call always advances past a produced statement; guard against a
            // stuck offset so a non-advancing location cannot loop forever.
            if self.resume_byte_position(resume.ptr())? <= position {
                break;
            }
        }
        Ok(results)
    }

    /// Invokes `AnalyzeNextStatement`, returning the next statement's
    /// `AnalyzerOutput` handle (0 when the input holds no further statement).
    fn analyze_next_statement(
        &mut self,
        resume: u64,
        options: u64,
        catalog: u64,
        type_factory: u64,
    ) -> Result<u64, Error> {
        let mut req = Vec::new();
        pb::append_handle(&mut req, 1, resume);
        pb::append_handle(&mut req, 2, options);
        pb::append_handle(&mut req, 3, catalog);
        pb::append_handle(&mut req, 4, type_factory);
        let resp = self.invoke(SVC_ANALYZER, MID_ANALYZE_NEXT_STATEMENT, &req)?;
        check_error(&resp)?;
        Ok(pb::read_handle_at_field(&resp, 2)?)
    }

    /// Reads a `ParseResumeLocation`'s current byte offset into the input.
    fn resume_byte_position(&mut self, resume: u64) -> Result<i32, Error> {
        let resp = self.invoke_handle(
            SVC_PARSE_RESUME_LOCATION,
            MID_RESUME_LOCATION_BYTE_POSITION,
            resume,
        )?;
        check_error(&resp)?;
        Ok(pb::read_int32_at_field(&resp, 1)?.unwrap_or(0))
    }
}
