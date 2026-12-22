//! End-to-end tests for the analyzer (`AnalyzeStatement`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    reason = "test code"
)]

#[expect(
    dead_code,
    reason = "shared with the native-engine tests, which use the rest"
)]
mod common;

use googlesql::{
    ArgumentCardinality, ArgumentOptions, ArgumentType, Catalog, ColumnDef, ColumnType,
    ConstantDef, ConstantValue, DefaultValue, EnumDef, EnumValue, Error, ErrorMessageMode,
    FunctionDef, FunctionKind, FunctionOptions, FunctionSignatureOptions, GraphEdgeTableDef,
    GraphLabelDef, GraphNodeReferenceDef, GraphNodeTableDef, GraphPropertyDef, LanguageFeature,
    LanguageVersion, LiteralValue, Module, NameResolutionMode, NamedArgumentKind, NamedCatalog,
    NamedType, ProcedureDef, ProductMode, PropertyGraphDef, QueryParameter, ResolvedNode,
    SignatureDef, StatementKind, StructField, TableDef, TvfArgument, TvfDef, WindowOrderSupport,
};

#[test]
fn analyzes_literal_select() {
    let mut module = Module::new().unwrap();

    // A literal SELECT needs no catalog entries, so it resolves against an
    // empty catalog.
    let result = module.analyze_statement("SELECT 1");

    assert!(
        result.is_ok(),
        "expected analysis to succeed, got: {result:?}"
    );
}

#[test]
fn analyzes_builtin_operator() {
    let mut module = Module::new().unwrap();

    // `+` resolves to the builtin `$add` function, which requires the builtin
    // functions to be registered in the catalog.
    let result = module.analyze_statement("SELECT 1 + 2 AS x");

    assert!(
        result.is_ok(),
        "expected analysis to succeed, got: {result:?}"
    );
}

#[test]
fn returns_error_for_unknown_table() {
    let mut module = Module::new().unwrap();

    // The catalog is empty, so referencing a table fails name resolution.
    let result = module.analyze_statement("SELECT x FROM missing_table");

    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a GoogleSql error, got: {result:?}"
    );
}

#[test]
fn analysis_error_carries_its_source_location() {
    let mut module = Module::new().unwrap();

    let users = TableDef {
        name: "users".to_string(),
        columns: vec![ColumnDef {
            name: "id".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    // `missing_col` starts at column 8 of the single-line query; GoogleSQL
    // reports the error there, and we expose that position structurally.
    let Err(Error::GoogleSql(err)) =
        module.analyze_output_columns("SELECT missing_col FROM users", &[users])
    else {
        panic!("expected an unresolved-name error");
    };

    assert_eq!(
        err.location().map(|loc| (loc.line(), loc.column())),
        Some((1, 8))
    );
    assert!(
        err.message().starts_with("Unrecognized name: missing_col"),
        "unexpected message: {}",
        err.message()
    );
}

#[test]
fn returns_error_for_invalid_sql() {
    let mut module = Module::new().unwrap();

    let result = module.analyze_statement("SELECT FROM");

    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a GoogleSql error, got: {result:?}"
    );
}

#[test]
fn analyzes_query_against_user_table() {
    let mut module = Module::new().unwrap();

    let users = TableDef {
        name: "users".to_string(),
        columns: vec![
            ColumnDef {
                name: "id".to_string(),
                ty: ColumnType::Int64,
            },
            ColumnDef {
                name: "name".to_string(),
                ty: ColumnType::String,
            },
        ],
    };

    // With the table registered in the catalog, its columns resolve.
    let result = module.analyze_statement_with_catalog("SELECT id, name FROM users", &[users]);

    assert!(
        result.is_ok(),
        "expected analysis to succeed, got: {result:?}"
    );
}

#[test]
fn analyzes_qualify_clause() {
    let mut module = Module::new().unwrap();

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![
            ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Int64,
            },
            ColumnDef {
                name: "b".to_string(),
                ty: ColumnType::Int64,
            },
        ],
    };

    // `QUALIFY` is gated behind a GoogleSQL language feature; the analyzer
    // enables the maximum language feature set so the clause resolves.
    let result = module.analyze_statement_with_catalog(
        "SELECT a FROM t QUALIFY ROW_NUMBER() OVER (PARTITION BY b ORDER BY a) = 1",
        &[t],
    );

    assert!(
        result.is_ok(),
        "expected analysis to succeed, got: {result:?}"
    );
}

#[test]
fn returns_error_for_unknown_column_in_user_table() {
    let mut module = Module::new().unwrap();

    let users = TableDef {
        name: "users".to_string(),
        columns: vec![ColumnDef {
            name: "id".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    // The table exists but the column does not, so name resolution fails.
    let result = module.analyze_statement_with_catalog("SELECT missing_col FROM users", &[users]);

    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a GoogleSql error, got: {result:?}"
    );
}

#[test]
fn resolves_columns_of_each_scalar_type() {
    let mut module = Module::new().unwrap();

    // Each ColumnType maps to a TypeFactory getter; registering a column of that
    // type and reading back the resolved output column's type name proves the
    // round-trip (SQL type name == the type we asked the factory for).
    let cases = [
        (ColumnType::Bytes, "BYTES"),
        (ColumnType::Date, "DATE"),
        (ColumnType::Datetime, "DATETIME"),
        (ColumnType::Time, "TIME"),
        (ColumnType::Timestamp, "TIMESTAMP"),
        (ColumnType::Numeric, "NUMERIC"),
        (ColumnType::BigNumeric, "BIGNUMERIC"),
        (ColumnType::Json, "JSON"),
        (ColumnType::Interval, "INTERVAL"),
        (ColumnType::Geography, "GEOGRAPHY"),
    ];

    for (ty, expected) in cases {
        let table = TableDef {
            name: "t".to_string(),
            columns: vec![ColumnDef {
                name: "c".to_string(),
                ty,
            }],
        };

        let columns = module
            .analyze_output_columns("SELECT c FROM t", &[table])
            .unwrap_or_else(|e| panic!("analysis failed for {expected}: {e:?}"));

        assert_eq!(
            columns.len(),
            1,
            "expected one output column for {expected}"
        );
        assert_eq!(
            columns[0].type_name(),
            expected,
            "resolved type name mismatch for {expected}"
        );
    }
}

#[test]
fn resolves_an_array_column() {
    let mut module = Module::new().unwrap();

    // An ARRAY<STRING> column: the element type is built first, then wrapped in
    // an array type, and the resolved output column's type name proves the
    // round-trip end to end.
    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "tags".to_string(),
            ty: ColumnType::Array(Box::new(ColumnType::String)),
        }],
    };

    let columns = module
        .analyze_output_columns("SELECT tags FROM t", &[table])
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "ARRAY<STRING>");
}

#[test]
fn unnests_an_array_column() {
    let mut module = Module::new().unwrap();

    // The array column is usable as a table source via UNNEST, and each element
    // resolves to the array's element type.
    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "scores".to_string(),
            ty: ColumnType::Array(Box::new(ColumnType::Int64)),
        }],
    };

    let columns = module
        .analyze_output_columns("SELECT s FROM t, UNNEST(scores) AS s", &[table])
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "INT64");
}

#[test]
fn resolves_a_struct_column() {
    let mut module = Module::new().unwrap();

    // A STRUCT<x INT64, y INT64> column: each field type is built and named,
    // then assembled into a struct type. The resolved output column's type name
    // proves fields keep their names, types, and order.
    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "point".to_string(),
            ty: ColumnType::Struct(vec![
                StructField {
                    name: "x".to_string(),
                    ty: ColumnType::Int64,
                },
                StructField {
                    name: "y".to_string(),
                    ty: ColumnType::Int64,
                },
            ]),
        }],
    };

    let columns = module
        .analyze_output_columns("SELECT point FROM t", &[table])
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "STRUCT<x INT64, y INT64>");
}

#[test]
fn resolves_a_field_of_a_struct_column() {
    let mut module = Module::new().unwrap();

    // A struct field is reachable by name and resolves to its declared type.
    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "p".to_string(),
            ty: ColumnType::Struct(vec![StructField {
                name: "label".to_string(),
                ty: ColumnType::String,
            }]),
        }],
    };

    let columns = module
        .analyze_output_columns("SELECT p.label FROM t", &[table])
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "STRING");
}

#[test]
fn resolves_an_array_of_structs_column() {
    let mut module = Module::new().unwrap();

    // Composition: the recursive builder handles ARRAY<STRUCT<...>>.
    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "items".to_string(),
            ty: ColumnType::Array(Box::new(ColumnType::Struct(vec![StructField {
                name: "n".to_string(),
                ty: ColumnType::Int64,
            }]))),
        }],
    };

    let columns = module
        .analyze_output_columns("SELECT items FROM t", &[table])
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "ARRAY<STRUCT<n INT64>>");
}

#[test]
fn resolves_a_registered_scalar_function() {
    let mut module = Module::new().unwrap();

    // A user-defined scalar function my_add(INT64, INT64) -> INT64. Without the
    // registration the call is an unrecognized-function error.
    let catalog = Catalog {
        tables: vec![],
        functions: vec![FunctionDef::scalar(
            "my_add",
            [ColumnType::Int64, ColumnType::Int64],
            ColumnType::Int64,
        )],
        constants: vec![],
        parameters: vec![],
        table_functions: vec![],
        catalogs: vec![],
        procedures: vec![],
        connections: vec![],
        types: vec![],
        enums: vec![],
        proto_files: vec![],
        property_graphs: vec![],
        expression_columns: vec![],
    };

    let columns = module
        .analyze_output_columns_in("SELECT my_add(1, 2) AS s", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "INT64");
}

#[test]
fn resolves_a_registered_aggregate_function() {
    let mut module = Module::new().unwrap();

    // A user-defined aggregate function my_agg(INT64) -> INT64. Registering it
    // with aggregate mode lets it be called with aggregate semantics over a
    // table column; a scalar registration would reject the aggregate call.
    let catalog = Catalog {
        tables: vec![TableDef {
            name: "t".to_string(),
            columns: vec![ColumnDef {
                name: "n".to_string(),
                ty: ColumnType::Int64,
            }],
        }],
        functions: vec![FunctionDef::aggregate(
            "my_agg",
            [ColumnType::Int64],
            ColumnType::Int64,
        )],
        constants: vec![],
        parameters: vec![],
        table_functions: vec![],
        catalogs: vec![],
        procedures: vec![],
        connections: vec![],
        types: vec![],
        enums: vec![],
        proto_files: vec![],
        property_graphs: vec![],
        expression_columns: vec![],
    };

    let columns = module
        .analyze_output_columns_in("SELECT my_agg(n) AS s FROM t", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "INT64");
}

#[test]
fn registered_function_type_checks_its_arguments() {
    let mut module = Module::new().unwrap();

    // The signature's argument types are enforced: passing a STRING where INT64
    // is declared must fail to resolve.
    let catalog = Catalog {
        tables: vec![],
        functions: vec![FunctionDef::scalar(
            "needs_int",
            [ColumnType::Int64],
            ColumnType::Bool,
        )],
        constants: vec![],
        parameters: vec![],
        table_functions: vec![],
        catalogs: vec![],
        procedures: vec![],
        connections: vec![],
        types: vec![],
        enums: vec![],
        proto_files: vec![],
        property_graphs: vec![],
        expression_columns: vec![],
    };

    let result = module.analyze_statement_in("SELECT needs_int('x')", &catalog);
    assert!(result.is_err(), "argument type mismatch must not resolve");
}

#[test]
fn resolves_a_registered_named_constant() {
    let mut module = Module::new().unwrap();

    // A named constant my_const of type INT64. Registering it lets the bare name
    // resolve as an expression yielding the constant's type; without it the name
    // is an unrecognized-column/name error.
    let catalog = Catalog {
        constants: vec![ConstantDef {
            name: "my_const".to_string(),
            value: ConstantValue::Int64(42),
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT my_const AS c", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "INT64");
}

#[test]
fn registered_string_constant_resolves_with_its_type() {
    let mut module = Module::new().unwrap();

    let catalog = Catalog {
        constants: vec![ConstantDef {
            name: "greeting".to_string(),
            value: ConstantValue::String("hi".to_string()),
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT greeting AS g", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "STRING");
}

#[test]
fn resolves_constants_of_each_scalar_value_type() {
    let mut module = Module::new().unwrap();

    // Exercises every ConstantValue variant, including a negative INT64 (the
    // full two's-complement varint path) and a DOUBLE (fixed64 encoding).
    let catalog = Catalog {
        constants: vec![
            ConstantDef {
                name: "neg".to_string(),
                value: ConstantValue::Int64(-7),
            },
            ConstantDef {
                name: "ratio".to_string(),
                value: ConstantValue::Double(3.5),
            },
            ConstantDef {
                name: "flag".to_string(),
                value: ConstantValue::Bool(true),
            },
        ],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT neg AS a, ratio AS b, flag AS c", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 3);
    assert_eq!(columns[0].type_name(), "INT64");
    assert_eq!(columns[1].type_name(), "DOUBLE");
    assert_eq!(columns[2].type_name(), "BOOL");
}

#[test]
fn declared_query_parameter_resolves_with_its_type() {
    let mut module = Module::new().unwrap();

    // Declaring @id as INT64 lets `SELECT @id` resolve to a known INT64 output
    // type, rather than an inferred/unknown parameter type.
    let catalog = Catalog {
        parameters: vec![QueryParameter {
            name: "id".to_string(),
            ty: ColumnType::Int64,
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT @id AS v", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "INT64");
}

#[test]
fn declared_query_parameter_type_checks_its_uses() {
    let mut module = Module::new().unwrap();

    // @n is declared INT64, so using it where a STRING is required must fail to
    // resolve — the declared type is enforced.
    let catalog = Catalog {
        parameters: vec![QueryParameter {
            name: "n".to_string(),
            ty: ColumnType::Int64,
        }],
        ..Catalog::default()
    };

    // `NOT` requires BOOL, so applying it to the INT64 parameter must fail.
    let result = module.analyze_statement_in("SELECT NOT @n", &catalog);
    assert!(result.is_err(), "declared parameter type must be enforced");
}

#[test]
fn unregistered_function_does_not_resolve() {
    let mut module = Module::new().unwrap();

    let empty = Catalog::default();
    let result = module.analyze_statement_in("SELECT my_add(1, 2)", &empty);
    assert!(result.is_err(), "unregistered function must not resolve");
}

#[test]
fn output_columns_of_dml_is_empty_for_now() {
    let mut module = Module::new().unwrap();

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "a".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    // Output-column extraction is defined only for `ResolvedQueryStmt`. A DML
    // statement now analyzes successfully but projects no query output columns,
    // so the result is empty rather than an error. Surfacing DML-specific
    // structure is left to a later slice.
    let columns = module
        .analyze_output_columns("INSERT INTO t (a) VALUES (1)", &[t])
        .unwrap();

    assert!(
        columns.is_empty(),
        "expected no output columns for DML, got {} column(s)",
        columns.len()
    );
}

#[test]
fn restricts_analysis_to_the_supported_statement_kinds() {
    let mut module = Module::new().unwrap();

    // Only query statements are allowed; DML/DDL kinds fall outside the set.
    module.set_supported_statement_kinds(&[StatementKind::Query]);

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "a".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    // A query is in the allowed set, so it resolves.
    let query = module.analyze_statement_with_catalog("SELECT a FROM t", std::slice::from_ref(&t));
    assert!(
        query.is_ok(),
        "expected the query to be accepted, got: {query:?}"
    );

    // INSERT is a DML kind outside the allowed set, so the analyzer rejects it.
    let insert = module.analyze_statement_with_catalog("INSERT INTO t (a) VALUES (1)", &[t]);
    assert!(
        matches!(insert, Err(Error::GoogleSql(_))),
        "expected INSERT to be rejected, got: {insert:?}"
    );
}

#[test]
fn empty_supported_statement_kinds_allows_every_kind() {
    let mut module = Module::new().unwrap();

    // An empty set mirrors ZetaSQL's `SetSupportedStatementKinds({})`, which
    // accepts every kind, so DDL keeps resolving.
    module.set_supported_statement_kinds(&[]);

    let result = module.analyze_statement_with_catalog("CREATE TABLE t (a INT64)", &[]);
    assert!(
        result.is_ok(),
        "expected CREATE TABLE to be accepted, got: {result:?}"
    );
}

#[test]
fn restricting_statement_kinds_still_admits_select() {
    let mut module = Module::new().unwrap();

    // `Query` is deliberately absent from the allowed set.
    module.set_supported_statement_kinds(&[StatementKind::Insert]);

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "a".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    let query = module.analyze_statement_with_catalog("SELECT a FROM t", std::slice::from_ref(&t));
    assert!(
        query.is_ok(),
        "expected SELECT to be admitted despite the restriction, got: {query:?}"
    );

    // The restriction is still in force for other kinds.
    let update = module.analyze_statement_with_catalog("UPDATE t SET a = 1 WHERE a = 2", &[t]);
    assert!(
        matches!(update, Err(Error::GoogleSql(_))),
        "expected UPDATE to be rejected, got: {update:?}"
    );
}

#[test]
fn supported_statement_kinds_can_allow_multiple_kinds() {
    let mut module = Module::new().unwrap();

    // Restrict to query and INSERT; UPDATE stays outside the set.
    module.set_supported_statement_kinds(&[StatementKind::Query, StatementKind::Insert]);

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "a".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    let insert = module
        .analyze_statement_with_catalog("INSERT INTO t (a) VALUES (1)", std::slice::from_ref(&t));
    assert!(
        insert.is_ok(),
        "expected INSERT to be accepted, got: {insert:?}"
    );

    let update = module.analyze_statement_with_catalog("UPDATE t SET a = 1 WHERE a = 2", &[t]);
    assert!(
        matches!(update, Err(Error::GoogleSql(_))),
        "expected UPDATE to be rejected, got: {update:?}"
    );
}

#[test]
fn disabling_the_qualify_feature_rejects_the_qualify_clause() {
    let mut module = Module::new().unwrap();

    // QUALIFY is gated behind its own language feature; disabling it makes the
    // clause fail to resolve even though the maximum feature set is otherwise on.
    module.disable_language_features(&[LanguageFeature::Qualify]);

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![
            ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Int64,
            },
            ColumnDef {
                name: "b".to_string(),
                ty: ColumnType::Int64,
            },
        ],
    };

    let qualified = module.analyze_statement_with_catalog(
        "SELECT a FROM t QUALIFY ROW_NUMBER() OVER (PARTITION BY b ORDER BY a) = 1",
        std::slice::from_ref(&t),
    );
    assert!(
        matches!(qualified, Err(Error::GoogleSql(_))),
        "expected QUALIFY to be rejected, got: {qualified:?}"
    );

    // A plain query does not use the disabled feature, so it still resolves.
    let plain = module.analyze_statement_with_catalog("SELECT a FROM t", std::slice::from_ref(&t));
    assert!(
        plain.is_ok(),
        "expected the plain query to be accepted, got: {plain:?}"
    );
}

#[test]
fn disabling_analytic_functions_rejects_window_functions() {
    let mut module = Module::new().unwrap();

    module.disable_language_features(&[LanguageFeature::AnalyticFunctions]);

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "a".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    let windowed =
        module.analyze_statement_with_catalog("SELECT ROW_NUMBER() OVER (ORDER BY a) FROM t", &[t]);
    assert!(
        matches!(windowed, Err(Error::GoogleSql(_))),
        "expected the window function to be rejected, got: {windowed:?}"
    );
}

#[test]
fn empty_disabled_feature_set_keeps_the_maximum_features() {
    let mut module = Module::new().unwrap();

    // An empty set disables nothing, so gated syntax such as QUALIFY still
    // resolves exactly as it does by default.
    module.disable_language_features(&[]);

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![
            ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Int64,
            },
            ColumnDef {
                name: "b".to_string(),
                ty: ColumnType::Int64,
            },
        ],
    };

    let result = module.analyze_statement_with_catalog(
        "SELECT a FROM t QUALIFY ROW_NUMBER() OVER (PARTITION BY b ORDER BY a) = 1",
        &[t],
    );
    assert!(
        result.is_ok(),
        "expected QUALIFY to be accepted, got: {result:?}"
    );
}

#[test]
fn enabling_only_analytic_functions_starts_from_a_minimal_feature_set() {
    let mut module = Module::new().unwrap();

    // Start from the minimal feature set (every feature off) and turn on only
    // analytic functions. Window functions then resolve, but any other gated
    // feature stays off, proving the base is minimal rather than maximal.
    module.enable_only_language_features(&[LanguageFeature::AnalyticFunctions]);

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![
            ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Int64,
            },
            ColumnDef {
                name: "b".to_string(),
                ty: ColumnType::Int64,
            },
        ],
    };

    let windowed = module.analyze_statement_with_catalog(
        "SELECT ROW_NUMBER() OVER (ORDER BY a) FROM t",
        std::slice::from_ref(&t),
    );
    assert!(
        windowed.is_ok(),
        "expected the window function to be accepted, got: {windowed:?}"
    );

    // QUALIFY is gated behind its own feature, which was not enabled, so it is
    // rejected even though analytic functions are on.
    let qualified = module.analyze_statement_with_catalog(
        "SELECT a FROM t QUALIFY ROW_NUMBER() OVER (PARTITION BY b ORDER BY a) = 1",
        std::slice::from_ref(&t),
    );
    assert!(
        matches!(qualified, Err(Error::GoogleSql(_))),
        "expected QUALIFY to be rejected, got: {qualified:?}"
    );
}

#[test]
fn empty_enabled_feature_set_disables_every_optional_feature() {
    let mut module = Module::new().unwrap();

    // An empty enable list leaves the minimal set untouched: every optional
    // feature is off, so gated syntax fails while a plain query still resolves.
    module.enable_only_language_features(&[]);

    let t = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "a".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    let plain = module.analyze_statement_with_catalog("SELECT a FROM t", std::slice::from_ref(&t));
    assert!(
        plain.is_ok(),
        "expected the plain query to be accepted, got: {plain:?}"
    );

    let windowed = module.analyze_statement_with_catalog(
        "SELECT ROW_NUMBER() OVER (ORDER BY a) FROM t",
        std::slice::from_ref(&t),
    );
    assert!(
        matches!(windowed, Err(Error::GoogleSql(_))),
        "expected the window function to be rejected, got: {windowed:?}"
    );
}

#[test]
fn analyzes_a_table_valued_function() {
    let mut module = Module::new().unwrap();

    // A fixed-output-schema TVF taking no arguments: calling it in a FROM clause
    // resolves to its declared output columns.
    let catalog = Catalog {
        table_functions: vec![TvfDef::new(
            "my_tvf",
            vec![
                ColumnDef {
                    name: "id".to_string(),
                    ty: ColumnType::Int64,
                },
                ColumnDef {
                    name: "name".to_string(),
                    ty: ColumnType::String,
                },
            ],
        )],
        ..Default::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT * FROM my_tvf()", &catalog)
        .unwrap_or_else(|e| panic!("analysis failed: {e:?}"));

    assert_eq!(columns.len(), 2, "expected the TVF's two output columns");
    assert_eq!(columns[0].name(), "id");
    assert_eq!(columns[0].type_name(), "INT64");
    assert_eq!(columns[1].name(), "name");
    assert_eq!(columns[1].type_name(), "STRING");
}

#[test]
fn analyzes_a_table_valued_function_with_a_scalar_argument() {
    let mut module = Module::new().unwrap();

    // A TVF taking one INT64 argument and returning a fixed one-column schema:
    // the call type-checks the argument and resolves to the output column.
    let catalog = Catalog {
        table_functions: vec![
            TvfDef::new(
                "my_tvf",
                vec![ColumnDef {
                    name: "v".to_string(),
                    ty: ColumnType::Int64,
                }],
            )
            .with_arguments(vec![TvfArgument::Scalar(ColumnType::Int64)]),
        ],
        ..Default::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT * FROM my_tvf(5)", &catalog)
        .unwrap_or_else(|e| panic!("analysis failed: {e:?}"));

    assert_eq!(columns.len(), 1, "expected the TVF's one output column");
    assert_eq!(columns[0].name(), "v");
    assert_eq!(columns[0].type_name(), "INT64");
}

#[test]
fn table_valued_function_type_checks_its_argument() {
    let mut module = Module::new().unwrap();

    // The argument is declared INT64, so passing a STRING must fail to resolve.
    let catalog = Catalog {
        table_functions: vec![
            TvfDef::new(
                "my_tvf",
                vec![ColumnDef {
                    name: "v".to_string(),
                    ty: ColumnType::Int64,
                }],
            )
            .with_arguments(vec![TvfArgument::Scalar(ColumnType::Int64)]),
        ],
        ..Default::default()
    };

    let result = module.analyze_statement_in("SELECT * FROM my_tvf('x')", &catalog);
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected an argument type error, got: {result:?}"
    );
}

#[test]
fn analyzes_a_table_valued_function_with_an_any_relation_argument() {
    let mut module = Module::new().unwrap();

    // A TVF taking any table as input and returning a fixed schema: a `TABLE t`
    // argument referencing a registered table resolves.
    let catalog = Catalog {
        tables: vec![TableDef {
            name: "t".to_string(),
            columns: vec![ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Int64,
            }],
        }],
        table_functions: vec![
            TvfDef::new(
                "my_tvf",
                vec![ColumnDef {
                    name: "v".to_string(),
                    ty: ColumnType::Int64,
                }],
            )
            .with_arguments(vec![TvfArgument::AnyRelation]),
        ],
        ..Default::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT * FROM my_tvf(TABLE t)", &catalog)
        .unwrap_or_else(|e| panic!("analysis failed: {e:?}"));

    assert_eq!(columns.len(), 1, "expected the TVF's one output column");
    assert_eq!(columns[0].name(), "v");
    assert_eq!(columns[0].type_name(), "INT64");
}

#[test]
fn analyzes_a_table_valued_function_with_a_typed_relation_argument() {
    let mut module = Module::new().unwrap();

    // A TVF whose input relation must match a schema of `(a INT64)`; a registered
    // table with that exact schema satisfies it.
    let catalog = Catalog {
        tables: vec![TableDef {
            name: "t".to_string(),
            columns: vec![ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Int64,
            }],
        }],
        table_functions: vec![
            TvfDef::new(
                "my_tvf",
                vec![ColumnDef {
                    name: "v".to_string(),
                    ty: ColumnType::Int64,
                }],
            )
            .with_arguments(vec![TvfArgument::Relation(vec![ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Int64,
            }])]),
        ],
        ..Default::default()
    };

    let result = module.analyze_statement_in("SELECT * FROM my_tvf(TABLE t)", &catalog);
    assert!(
        result.is_ok(),
        "expected the matching-schema table argument to resolve, got: {result:?}"
    );
}

#[test]
fn rejects_unknown_table_valued_function() {
    let mut module = Module::new().unwrap();

    // No TVF named `missing_tvf` is registered, so the call fails to resolve.
    let result = module.analyze_statement_in("SELECT * FROM missing_tvf()", &Catalog::default());
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected an unresolved-function error, got: {result:?}"
    );
}

#[test]
fn analyzes_a_query_against_a_nested_catalog() {
    let mut module = Module::new().unwrap();

    // Register a sub-catalog "ds" holding table "t"; the table then resolves
    // under the qualified name "ds.t", mirroring a BigQuery dataset.table.
    let catalog = Catalog {
        catalogs: vec![NamedCatalog {
            name: "ds".to_string(),
            catalog: Catalog {
                tables: vec![TableDef {
                    name: "t".to_string(),
                    columns: vec![ColumnDef {
                        name: "a".to_string(),
                        ty: ColumnType::Int64,
                    }],
                }],
                ..Catalog::default()
            },
        }],
        ..Catalog::default()
    };

    let result = module.analyze_statement_in("SELECT a FROM ds.t", &catalog);
    assert!(
        result.is_ok(),
        "expected the qualified table to resolve, got: {result:?}"
    );
}

#[test]
fn nested_catalog_tables_are_not_visible_unqualified() {
    let mut module = Module::new().unwrap();

    // The table lives only inside the "ds" sub-catalog, so referencing it
    // without the "ds." prefix must fail: the namespace is not flattened.
    let catalog = Catalog {
        catalogs: vec![NamedCatalog {
            name: "ds".to_string(),
            catalog: Catalog {
                tables: vec![TableDef {
                    name: "t".to_string(),
                    columns: vec![ColumnDef {
                        name: "a".to_string(),
                        ty: ColumnType::Int64,
                    }],
                }],
                ..Catalog::default()
            },
        }],
        ..Catalog::default()
    };

    let result = module.analyze_statement_in("SELECT a FROM t", &catalog);
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected the unqualified table to be unresolved, got: {result:?}"
    );
}

#[test]
fn analyzes_a_query_against_a_two_level_nested_catalog() {
    let mut module = Module::new().unwrap();

    // Nest catalogs two deep ("a" -> "b" -> table "t") so the table resolves
    // under the fully qualified "a.b.t".
    let catalog = Catalog {
        catalogs: vec![NamedCatalog {
            name: "a".to_string(),
            catalog: Catalog {
                catalogs: vec![NamedCatalog {
                    name: "b".to_string(),
                    catalog: Catalog {
                        tables: vec![TableDef {
                            name: "t".to_string(),
                            columns: vec![ColumnDef {
                                name: "n".to_string(),
                                ty: ColumnType::Int64,
                            }],
                        }],
                        ..Catalog::default()
                    },
                }],
                ..Catalog::default()
            },
        }],
        ..Catalog::default()
    };

    let result = module.analyze_statement_in("SELECT n FROM a.b.t", &catalog);
    assert!(
        result.is_ok(),
        "expected the two-level qualified table to resolve, got: {result:?}"
    );
}

#[test]
fn resolves_a_range_column() {
    let mut module = Module::new().unwrap();

    // A RANGE<DATE> column: the element type (DATE) is built first, then wrapped
    // in a range type, and the resolved output column's type name proves the
    // round-trip end to end.
    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "span".to_string(),
            ty: ColumnType::Range(Box::new(ColumnType::Date)),
        }],
    };

    let columns = module
        .analyze_output_columns("SELECT span FROM t", &[table])
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "RANGE<DATE>");
}

#[test]
fn rejects_a_range_of_an_unsupported_element_type() {
    let mut module = Module::new().unwrap();

    // GoogleSQL only allows RANGE over DATE, DATETIME, or TIMESTAMP, so a
    // RANGE<INT64> is rejected when the type is built.
    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "span".to_string(),
            ty: ColumnType::Range(Box::new(ColumnType::Int64)),
        }],
    };

    let result = module.analyze_output_columns("SELECT span FROM t", &[table]);
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected RANGE<INT64> to be rejected, got: {result:?}"
    );
}

#[test]
fn resolves_a_map_column() {
    let mut module = Module::new().unwrap();

    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "m".to_string(),
            ty: ColumnType::Map(Box::new(ColumnType::String), Box::new(ColumnType::Int64)),
        }],
    };

    let columns = module
        .analyze_output_columns("SELECT m FROM t", &[table])
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "MAP<STRING, INT64>");
}

#[test]
fn analyzes_a_call_to_a_registered_procedure() {
    let mut module = Module::new().unwrap();

    // A procedure taking one INT64 argument; CALL with a matching argument
    // resolves against it.
    let catalog = Catalog {
        procedures: vec![
            ProcedureDef::new("my_proc")
                .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64)),
        ],
        ..Catalog::default()
    };

    let result = module.analyze_statement_in("CALL my_proc(1)", &catalog);
    assert!(
        result.is_ok(),
        "expected the CALL to resolve, got: {result:?}"
    );
}

#[test]
fn procedure_call_type_checks_its_argument() {
    let mut module = Module::new().unwrap();

    // The procedure expects INT64; calling it with a STRING fails type checking.
    let catalog = Catalog {
        procedures: vec![
            ProcedureDef::new("my_proc")
                .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64)),
        ],
        ..Catalog::default()
    };

    let result = module.analyze_statement_in("CALL my_proc('x')", &catalog);
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a type-mismatch error, got: {result:?}"
    );
}

#[test]
fn rejects_a_call_to_an_unknown_procedure() {
    let mut module = Module::new().unwrap();

    let result = module.analyze_statement_in("CALL missing_proc()", &Catalog::default());
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected an unknown-procedure error, got: {result:?}"
    );
}

#[test]
fn analyzes_create_external_table_with_a_registered_connection() {
    let mut module = Module::new().unwrap();

    // The CREATE EXTERNAL TABLE statement references connection "conn"; with it
    // registered, the connection resolves and the statement analyzes.
    let catalog = Catalog {
        connections: vec!["conn".to_string()],
        ..Catalog::default()
    };

    let result = module.analyze_statement_in(
        "CREATE EXTERNAL TABLE t WITH CONNECTION conn OPTIONS(uris=['gs://b/f'], format='CSV')",
        &catalog,
    );
    assert!(
        result.is_ok(),
        "expected the connection to resolve, got: {result:?}"
    );
}

#[test]
fn rejects_a_reference_to_an_unknown_connection() {
    let mut module = Module::new().unwrap();

    let result = module.analyze_statement_in(
        "CREATE EXTERNAL TABLE t WITH CONNECTION conn OPTIONS(uris=['gs://b/f'], format='CSV')",
        &Catalog::default(),
    );
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a connection-not-found error, got: {result:?}"
    );
}

#[test]
fn resolves_a_named_type_in_a_cast() {
    let mut module = Module::new().unwrap();

    // Register "point" as an alias for STRUCT<x FLOAT64, y FLOAT64>; the name is
    // then usable as a type, and the CAST resolves to the underlying struct.
    let catalog = Catalog {
        types: vec![NamedType {
            name: "point".to_string(),
            ty: ColumnType::Struct(vec![
                StructField {
                    name: "x".to_string(),
                    ty: ColumnType::Float64,
                },
                StructField {
                    name: "y".to_string(),
                    ty: ColumnType::Float64,
                },
            ]),
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT CAST(NULL AS point) AS p", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    // FLOAT64 renders as DOUBLE in the resolved type name (internal product mode).
    assert_eq!(columns[0].type_name(), "STRUCT<x DOUBLE, y DOUBLE>");
}

#[test]
fn rejects_a_cast_to_an_unknown_type() {
    let mut module = Module::new().unwrap();

    let result = module.analyze_statement_in("SELECT CAST(NULL AS my_type)", &Catalog::default());
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a type-not-found error, got: {result:?}"
    );
}

#[test]
fn resolves_an_enum_type_in_a_cast() {
    let mut module = Module::new().unwrap();

    // Register "Color" as an enum with two values; the name is then usable as a
    // type, and a CAST to it resolves.
    let catalog = Catalog {
        enums: vec![EnumDef {
            name: "Color".to_string(),
            values: vec![
                EnumValue {
                    name: "RED".to_string(),
                    number: 0,
                },
                EnumValue {
                    name: "GREEN".to_string(),
                    number: 1,
                },
            ],
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT CAST(1 AS Color) AS c", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    // An enum type resolves to its catalog name; casting a string literal to it
    // also resolves (GoogleSQL defers value validation to runtime).
    assert_eq!(columns[0].type_name(), "Color");
    assert!(
        module
            .analyze_statement_in("SELECT CAST('RED' AS Color)", &catalog)
            .is_ok()
    );
}

#[test]
fn resolves_multiple_enum_types() {
    let mut module = Module::new().unwrap();

    // Two enums are built into one shared descriptor pool (each in its own
    // uniquely named file), and both become usable as types.
    let catalog = Catalog {
        enums: vec![
            EnumDef {
                name: "Color".to_string(),
                values: vec![EnumValue {
                    name: "RED".to_string(),
                    number: 0,
                }],
            },
            EnumDef {
                name: "Size".to_string(),
                values: vec![
                    EnumValue {
                        name: "SMALL".to_string(),
                        number: 0,
                    },
                    EnumValue {
                        name: "LARGE".to_string(),
                        number: 1,
                    },
                ],
            },
        ],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in(
            "SELECT CAST(0 AS Color) AS c, CAST(1 AS Size) AS s",
            &catalog,
        )
        .unwrap();

    assert_eq!(columns.len(), 2);
    assert_eq!(columns[0].type_name(), "Color");
    assert_eq!(columns[1].type_name(), "Size");
}

// --- Minimal protobuf wire encoders, just enough to build a FileDescriptorProto
// for the proto-type tests. A real caller would obtain these bytes from
// `protoc --descriptor_set_out` or a protobuf library.

fn wire_varint(buf: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = u8::try_from(v & 0x7f).unwrap();
        v >>= 7;
        if v == 0 {
            buf.push(byte);
            break;
        }
        buf.push(byte | 0x80);
    }
}

fn wire_len_delimited(buf: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    wire_varint(buf, u64::from(field) << 3 | 2);
    wire_varint(buf, u64::try_from(bytes.len()).unwrap());
    buf.extend_from_slice(bytes);
}

fn wire_string(buf: &mut Vec<u8>, field: u32, s: &str) {
    wire_len_delimited(buf, field, s.as_bytes());
}

fn wire_int32(buf: &mut Vec<u8>, field: u32, v: i32) {
    wire_varint(buf, u64::from(field) << 3);
    wire_varint(buf, u64::from(v.unsigned_abs()));
}

/// Serializes a `FileDescriptorProto` declaring one message:
/// `message <name> { optional string <field_name> = 1; }`.
fn person_file_descriptor(name: &str, field_name: &str) -> Vec<u8> {
    // FieldDescriptorProto: name=1, number=3, label=4 (LABEL_OPTIONAL=1),
    // type=5 (TYPE_STRING=9).
    let mut field = Vec::new();
    wire_string(&mut field, 1, field_name);
    wire_int32(&mut field, 3, 1);
    wire_int32(&mut field, 4, 1);
    wire_int32(&mut field, 5, 9);

    // DescriptorProto: name=1, field=2.
    let mut message = Vec::new();
    wire_string(&mut message, 1, name);
    wire_len_delimited(&mut message, 2, &field);

    // FileDescriptorProto: name=1, message_type=4.
    let mut file = Vec::new();
    wire_string(&mut file, 1, "person.proto");
    wire_len_delimited(&mut file, 4, &message);
    file
}

#[test]
fn resolves_a_proto_typed_column() {
    let mut module = Module::new().unwrap();

    // The descriptor bytes declare a `Person` message; a column typed as that
    // proto message resolves against the pool built from `proto_files`.
    let catalog = Catalog {
        proto_files: vec![person_file_descriptor("Person", "name")],
        tables: vec![TableDef {
            name: "t".to_string(),
            columns: vec![ColumnDef {
                name: "p".to_string(),
                ty: ColumnType::Proto("Person".to_string()),
            }],
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT p FROM t", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "Person");
}

#[test]
fn resolves_a_proto_type_inside_an_array() {
    let mut module = Module::new().unwrap();

    // ColumnType::Proto composes with the other type constructors: an
    // ARRAY<Person> column builds the proto element type via the pool, then
    // wraps it, proving proto resolution reaches nested type building.
    let catalog = Catalog {
        proto_files: vec![person_file_descriptor("Person", "name")],
        types: vec![NamedType {
            name: "people".to_string(),
            ty: ColumnType::Array(Box::new(ColumnType::Proto("Person".to_string()))),
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT CAST(NULL AS people) AS ps", &catalog)
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "ARRAY<Person>");
}

#[test]
fn rejects_a_proto_type_without_descriptors() {
    let mut module = Module::new().unwrap();

    // Referencing a proto type with no `proto_files` registered cannot resolve.
    let catalog = Catalog {
        tables: vec![TableDef {
            name: "t".to_string(),
            columns: vec![ColumnDef {
                name: "p".to_string(),
                ty: ColumnType::Proto("Person".to_string()),
            }],
        }],
        ..Catalog::default()
    };

    let result = module.analyze_statement_in("SELECT p FROM t", &catalog);
    assert!(
        result.is_err(),
        "expected resolution to fail without descriptors, got: {result:?}"
    );
}

#[test]
fn resolves_a_graph_query_over_a_property_graph() {
    let mut module = Module::new().unwrap();

    // Register a property graph "people" with a single node table "Person"
    // backed by an (id, name) input table and exposing a "Person" label with an
    // "id" and a "name" property. A graph query then resolves against it and a
    // property access `n.name` types as the property's declared type.
    let catalog = Catalog {
        property_graphs: vec![PropertyGraphDef {
            name: "people".to_string(),
            node_tables: vec![GraphNodeTableDef {
                name: "Person".to_string(),
                columns: vec![
                    ColumnDef {
                        name: "id".to_string(),
                        ty: ColumnType::Int64,
                    },
                    ColumnDef {
                        name: "name".to_string(),
                        ty: ColumnType::String,
                    },
                ],
                key_columns: vec![0],
                labels: vec![GraphLabelDef {
                    name: "Person".to_string(),
                    properties: vec![
                        GraphPropertyDef {
                            name: "id".to_string(),
                            ty: ColumnType::Int64,
                            value_sql: "id".to_string(),
                        },
                        GraphPropertyDef {
                            name: "name".to_string(),
                            ty: ColumnType::String,
                            value_sql: "name".to_string(),
                        },
                    ],
                }],
            }],
            edge_tables: vec![],
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in(
            "GRAPH people MATCH (n:Person) RETURN n.name AS name",
            &catalog,
        )
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "STRING");
}

#[test]
fn rejects_a_graph_query_against_an_unknown_label() {
    let mut module = Module::new().unwrap();

    // The graph exposes only the "Person" label, so a pattern matching a label
    // that was never registered fails to resolve — proving labels are wired into
    // the graph rather than accepted unconditionally.
    let catalog = Catalog {
        property_graphs: vec![PropertyGraphDef {
            name: "people".to_string(),
            node_tables: vec![GraphNodeTableDef {
                name: "Person".to_string(),
                columns: vec![ColumnDef {
                    name: "id".to_string(),
                    ty: ColumnType::Int64,
                }],
                key_columns: vec![0],
                labels: vec![GraphLabelDef {
                    name: "Person".to_string(),
                    properties: vec![GraphPropertyDef {
                        name: "id".to_string(),
                        ty: ColumnType::Int64,
                        value_sql: "id".to_string(),
                    }],
                }],
            }],
            edge_tables: vec![],
        }],
        ..Catalog::default()
    };

    let result =
        module.analyze_statement_in("GRAPH people MATCH (n:Unknown) RETURN n.id AS id", &catalog);
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected an unknown-label error, got: {result:?}"
    );
}

#[test]
fn resolves_a_graph_query_over_edges() {
    let mut module = Module::new().unwrap();

    // A graph with a "Person" node table and a "Knows" edge table connecting one
    // person to another. A path pattern `(a:Person)-[e:Knows]->(b:Person)` then
    // resolves, proving the edge table and its source/destination node
    // references are wired into the graph.
    let catalog = Catalog {
        property_graphs: vec![PropertyGraphDef {
            name: "social".to_string(),
            node_tables: vec![GraphNodeTableDef {
                name: "Person".to_string(),
                columns: vec![
                    ColumnDef {
                        name: "id".to_string(),
                        ty: ColumnType::Int64,
                    },
                    ColumnDef {
                        name: "name".to_string(),
                        ty: ColumnType::String,
                    },
                ],
                key_columns: vec![0],
                labels: vec![GraphLabelDef {
                    name: "Person".to_string(),
                    properties: vec![GraphPropertyDef {
                        name: "name".to_string(),
                        ty: ColumnType::String,
                        value_sql: "name".to_string(),
                    }],
                }],
            }],
            edge_tables: vec![GraphEdgeTableDef {
                name: "Knows".to_string(),
                columns: vec![
                    ColumnDef {
                        name: "from_id".to_string(),
                        ty: ColumnType::Int64,
                    },
                    ColumnDef {
                        name: "to_id".to_string(),
                        ty: ColumnType::Int64,
                    },
                ],
                key_columns: vec![0, 1],
                labels: vec![GraphLabelDef {
                    name: "Knows".to_string(),
                    properties: vec![],
                }],
                source: GraphNodeReferenceDef {
                    node_table: "Person".to_string(),
                    edge_columns: vec![0],
                    node_columns: vec![0],
                },
                destination: GraphNodeReferenceDef {
                    node_table: "Person".to_string(),
                    edge_columns: vec![1],
                    node_columns: vec![0],
                },
            }],
        }],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in(
            "GRAPH social MATCH (a:Person)-[e:Knows]->(b:Person) RETURN a.name AS name",
            &catalog,
        )
        .unwrap();

    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].type_name(), "STRING");
}

#[test]
fn rejects_an_edge_referencing_an_unknown_node_table() {
    let mut module = Module::new().unwrap();

    // The edge's source references a node table "Ghost" that the graph never
    // declares, so building the graph fails before analysis.
    let catalog = Catalog {
        property_graphs: vec![PropertyGraphDef {
            name: "social".to_string(),
            node_tables: vec![GraphNodeTableDef {
                name: "Person".to_string(),
                columns: vec![ColumnDef {
                    name: "id".to_string(),
                    ty: ColumnType::Int64,
                }],
                key_columns: vec![0],
                labels: vec![GraphLabelDef {
                    name: "Person".to_string(),
                    properties: vec![],
                }],
            }],
            edge_tables: vec![GraphEdgeTableDef {
                name: "Knows".to_string(),
                columns: vec![
                    ColumnDef {
                        name: "from_id".to_string(),
                        ty: ColumnType::Int64,
                    },
                    ColumnDef {
                        name: "to_id".to_string(),
                        ty: ColumnType::Int64,
                    },
                ],
                key_columns: vec![0, 1],
                labels: vec![GraphLabelDef {
                    name: "Knows".to_string(),
                    properties: vec![],
                }],
                source: GraphNodeReferenceDef {
                    node_table: "Ghost".to_string(),
                    edge_columns: vec![0],
                    node_columns: vec![0],
                },
                destination: GraphNodeReferenceDef {
                    node_table: "Person".to_string(),
                    edge_columns: vec![1],
                    node_columns: vec![0],
                },
            }],
        }],
        ..Catalog::default()
    };

    let result = module.analyze_statement_in(
        "GRAPH social MATCH (a:Person)-[e:Knows]->(b:Person) RETURN 1 AS x",
        &catalog,
    );
    assert!(
        matches!(result, Err(Error::Protocol(_))),
        "expected an unknown-node-table error, got: {result:?}"
    );
}

#[test]
fn analyze_expression_returns_the_inferred_scalar_type() {
    let mut module = Module::new().unwrap();

    // `1 + 1` resolves via the builtin `$add`, so the expression's inferred
    // type is INT64.
    let type_name = module.analyze_expression("1 + 1", &[]).unwrap();

    assert_eq!(type_name, "INT64");
}

#[test]
fn analyze_expression_types_a_function_call() {
    let mut module = Module::new().unwrap();

    // CONCAT over string literals resolves to STRING.
    let type_name = module.analyze_expression("CONCAT('a', 'b')", &[]).unwrap();

    assert_eq!(type_name, "STRING");
}

#[test]
fn analyze_expression_types_a_comparison_as_bool() {
    let mut module = Module::new().unwrap();

    let type_name = module.analyze_expression("1 = 2", &[]).unwrap();

    assert_eq!(type_name, "BOOL");
}

#[test]
fn analyze_expression_errors_on_unresolved_name() {
    let mut module = Module::new().unwrap();

    // `foo` is neither a catalog constant nor an in-scope column, so name
    // resolution fails instead of silently producing a type.
    let result = module.analyze_expression("foo + 1", &[]);

    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a GoogleSql error, got: {result:?}"
    );
}

#[test]
fn analyze_expression_in_resolves_a_catalog_constant() {
    let mut module = Module::new().unwrap();

    // A named constant of type INT64; referencing it in an expression yields a
    // type derived from the constant.
    let catalog = Catalog {
        constants: vec![ConstantDef {
            name: "my_const".to_string(),
            value: ConstantValue::Int64(42),
        }],
        ..Catalog::default()
    };

    let type_name = module
        .analyze_expression_in("my_const * 2", &catalog)
        .unwrap();

    assert_eq!(type_name, "INT64");
}

#[test]
fn analyze_expression_with_columns_resolves_a_column_reference() {
    let mut module = Module::new().unwrap();

    // `a` and `b` are in-scope expression columns, so `a + b` resolves to the
    // combined INT64 type even though there is no table.
    let columns = vec![
        ColumnDef {
            name: "a".to_string(),
            ty: ColumnType::Int64,
        },
        ColumnDef {
            name: "b".to_string(),
            ty: ColumnType::Int64,
        },
    ];

    let type_name = module
        .analyze_expression_with_columns("a + b", &columns)
        .unwrap();

    assert_eq!(type_name, "INT64");
}

#[test]
fn analyze_expression_with_columns_passes_the_column_type_through() {
    let mut module = Module::new().unwrap();

    // A STRING column fed through UPPER resolves to STRING, confirming the
    // declared column type reaches the analyzer.
    let columns = vec![ColumnDef {
        name: "name".to_string(),
        ty: ColumnType::String,
    }];

    let type_name = module
        .analyze_expression_with_columns("UPPER(name)", &columns)
        .unwrap();

    assert_eq!(type_name, "STRING");
}

#[test]
fn analyze_expression_with_columns_errors_on_an_undeclared_column() {
    let mut module = Module::new().unwrap();

    // Only `a` is in scope; referencing `b` fails name resolution instead of
    // silently producing a type.
    let columns = vec![ColumnDef {
        name: "a".to_string(),
        ty: ColumnType::Int64,
    }];

    let result = module.analyze_expression_with_columns("a + b", &columns);

    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a GoogleSql error, got: {result:?}"
    );
}

#[test]
fn analyze_expression_in_resolves_a_catalog_expression_column() {
    let mut module = Module::new().unwrap();

    // Expression columns declared on the catalog are in scope alongside its
    // constants and functions, so `qty * 2` resolves against the INT64 column.
    let catalog = Catalog {
        expression_columns: vec![ColumnDef {
            name: "qty".to_string(),
            ty: ColumnType::Int64,
        }],
        ..Catalog::default()
    };

    let type_name = module.analyze_expression_in("qty * 2", &catalog).unwrap();

    assert_eq!(type_name, "INT64");
}

#[test]
fn analyze_type_resolves_a_builtin_scalar_type() {
    let mut module = Module::new().unwrap();

    let type_name = module.analyze_type("INT64", &[]).unwrap();

    assert_eq!(type_name, "INT64");
}

#[test]
fn analyze_type_resolves_a_structural_type() {
    let mut module = Module::new().unwrap();

    // ARRAY and STRUCT type names round-trip through the resolved type's name.
    assert_eq!(
        module.analyze_type("ARRAY<STRING>", &[]).unwrap(),
        "ARRAY<STRING>"
    );
    assert_eq!(
        module
            .analyze_type("STRUCT<a INT64, b STRING>", &[])
            .unwrap(),
        "STRUCT<a INT64, b STRING>"
    );
}

#[test]
fn analyze_type_errors_on_unknown_type() {
    let mut module = Module::new().unwrap();

    // `nosuchtype` is not a builtin nor catalog-defined type name.
    let result = module.analyze_type("nosuchtype", &[]);

    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a GoogleSql error, got: {result:?}"
    );
}

#[test]
fn analyze_type_in_resolves_a_catalog_named_type() {
    let mut module = Module::new().unwrap();

    // "point" is a catalog alias for a struct; resolving the name yields the
    // underlying type (FLOAT64 renders as DOUBLE in internal product mode).
    let catalog = Catalog {
        types: vec![NamedType {
            name: "point".to_string(),
            ty: ColumnType::Struct(vec![
                StructField {
                    name: "x".to_string(),
                    ty: ColumnType::Float64,
                },
                StructField {
                    name: "y".to_string(),
                    ty: ColumnType::Float64,
                },
            ]),
        }],
        ..Catalog::default()
    };

    let type_name = module.analyze_type_in("point", &catalog).unwrap();

    assert_eq!(type_name, "STRUCT<x DOUBLE, y DOUBLE>");
}

#[test]
fn product_mode_defaults_to_internal_type_names() {
    let mut module = Module::new().unwrap();

    // Internal (the default) renders the 64-bit float type as DOUBLE.
    assert_eq!(module.analyze_type("FLOAT64", &[]).unwrap(), "DOUBLE");
}

#[test]
fn external_product_mode_renders_bigquery_type_names() {
    let mut module = Module::new().unwrap();
    module.set_product_mode(ProductMode::External);

    // External (BigQuery) mode renders the same type as FLOAT64.
    assert_eq!(module.analyze_type("FLOAT64", &[]).unwrap(), "FLOAT64");
    assert_eq!(
        module.analyze_type("STRUCT<x FLOAT64>", &[]).unwrap(),
        "STRUCT<x FLOAT64>"
    );
}

#[test]
fn product_mode_affects_resolved_output_column_type_names() {
    let mut module = Module::new().unwrap();
    module.set_product_mode(ProductMode::External);

    let table = TableDef {
        name: "t".to_string(),
        columns: vec![ColumnDef {
            name: "c".to_string(),
            ty: ColumnType::Float64,
        }],
    };

    let columns = module
        .analyze_output_columns("SELECT c FROM t", &[table])
        .unwrap();

    assert_eq!(columns[0].type_name(), "FLOAT64");
}

#[test]
fn product_mode_can_be_switched_back_to_internal() {
    let mut module = Module::new().unwrap();

    module.set_product_mode(ProductMode::External);
    assert_eq!(module.analyze_type("FLOAT64", &[]).unwrap(), "FLOAT64");

    module.set_product_mode(ProductMode::Internal);
    assert_eq!(module.analyze_type("FLOAT64", &[]).unwrap(), "DOUBLE");
}

#[test]
fn analyze_statements_counts_every_statement_in_a_script() {
    let mut module = Module::new().unwrap();

    // Three semicolon-separated statements are each analyzed in turn.
    let count = module
        .analyze_statements("SELECT 1; SELECT 2; SELECT 3", &[])
        .unwrap();

    assert_eq!(count, 3);
}

#[test]
fn analyze_statements_accepts_a_single_statement_without_a_trailing_semicolon() {
    let mut module = Module::new().unwrap();

    let count = module.analyze_statements("SELECT 1", &[]).unwrap();

    assert_eq!(count, 1);
}

#[test]
fn analyze_statements_ignores_a_trailing_semicolon_and_whitespace() {
    let mut module = Module::new().unwrap();

    // A final semicolon and trailing whitespace do not count as another
    // statement.
    let count = module.analyze_statements("SELECT 1;\n  ", &[]).unwrap();

    assert_eq!(count, 1);
}

#[test]
fn analyze_statements_ignores_a_trailing_comment() {
    let mut module = Module::new().unwrap();

    // A comment after the last statement is not a further statement: the
    // analyzer skips it and reports end of input.
    assert_eq!(
        module
            .analyze_statements("SELECT 1; -- trailing", &[])
            .unwrap(),
        1
    );
    assert_eq!(
        module
            .analyze_statements("SELECT 1; /* block */", &[])
            .unwrap(),
        1
    );
}

#[test]
fn analyze_statements_reports_zero_for_an_empty_script() {
    let mut module = Module::new().unwrap();

    assert_eq!(module.analyze_statements("", &[]).unwrap(), 0);
    assert_eq!(module.analyze_statements("   \n ", &[]).unwrap(), 0);
}

#[test]
fn analyze_statements_fails_on_the_first_invalid_statement() {
    let mut module = Module::new().unwrap();

    // The second statement references an unknown name, so analysis of the
    // script fails.
    let result = module.analyze_statements("SELECT 1; SELECT missing_name", &[]);

    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "expected a GoogleSql error, got: {result:?}"
    );
}

#[test]
fn analyze_statements_resolves_each_statement_against_the_catalog() {
    let mut module = Module::new().unwrap();

    let users = TableDef {
        name: "users".to_string(),
        columns: vec![ColumnDef {
            name: "id".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    // Both statements reference the registered table.
    let count = module
        .analyze_statements("SELECT id FROM users; SELECT COUNT(*) FROM users", &[users])
        .unwrap();

    assert_eq!(count, 2);
}

#[test]
fn undeclared_parameter_types_infers_a_positional_parameter() {
    let mut module = Module::new().unwrap();

    // `?` added to an INT64 literal must itself resolve to INT64.
    let types = module
        .undeclared_parameter_types("SELECT ? + 1", &[])
        .unwrap();

    assert_eq!(types, vec!["INT64"]);
}

#[test]
fn undeclared_parameter_types_reports_each_parameter_in_order() {
    let mut module = Module::new().unwrap();

    // Two positional parameters, both used where a STRING is expected.
    let types = module
        .undeclared_parameter_types("SELECT CONCAT(?, ?)", &[])
        .unwrap();

    assert_eq!(types, vec!["STRING", "STRING"]);
}

#[test]
fn undeclared_parameter_types_is_empty_without_parameters() {
    let mut module = Module::new().unwrap();

    assert!(matches!(
        module
            .undeclared_parameter_types("SELECT 1", &[])
            .unwrap()
            .as_slice(),
        []
    ));
}

#[test]
fn undeclared_parameter_types_resolves_against_the_catalog() {
    let mut module = Module::new().unwrap();

    let users = TableDef {
        name: "users".to_string(),
        columns: vec![ColumnDef {
            name: "id".to_string(),
            ty: ColumnType::Int64,
        }],
    };

    // The parameter is compared against an INT64 column, so it infers INT64.
    let types = module
        .undeclared_parameter_types("SELECT id FROM users WHERE id = ?", &[users])
        .unwrap();

    assert_eq!(types, vec!["INT64"]);
}

const MISSING_TABLE_SQL: &str = "SELECT x\nFROM missing_table";

fn analysis_error_in(module: &mut Module) -> googlesql::SqlError {
    match module.analyze_statement(MISSING_TABLE_SQL) {
        Err(googlesql::Error::GoogleSql(e)) => e,
        other => panic!("expected a GoogleSql error, got: {other:?}"),
    }
}

fn analysis_error_with(mode: Option<ErrorMessageMode>) -> googlesql::SqlError {
    let mut module = Module::new().unwrap();
    if let Some(mode) = mode {
        module.set_error_message_mode(mode);
    }
    analysis_error_in(&mut module)
}

#[test]
fn error_message_mode_defaults_to_one_line_with_a_location_suffix() {
    let err = analysis_error_with(None);
    assert_eq!(err.message(), "Table not found: missing_table [at 2:6]");
    assert_eq!(err.location().map(|l| (l.line(), l.column())), Some((2, 6)));
}

#[test]
fn with_payload_error_message_mode_drops_the_inline_location() {
    let err = analysis_error_with(Some(ErrorMessageMode::WithPayload));
    assert_eq!(err.message(), "Table not found: missing_table");
    assert_eq!(err.location(), None);
}

#[test]
fn multi_line_error_message_mode_appends_the_source_line_and_caret() {
    let err = analysis_error_with(Some(ErrorMessageMode::MultiLineWithCaret));
    assert_eq!(
        err.message(),
        "Table not found: missing_table [at 2:6]\nFROM missing_table\n     ^"
    );
    // The `[at line:column]` suffix ends the first line, so the structured
    // location survives even though the message continues past it.
    assert_eq!(err.location().map(|l| (l.line(), l.column())), Some((2, 6)));
}

#[test]
fn error_message_mode_can_be_switched_back() {
    let mut module = Module::new().unwrap();
    module.set_error_message_mode(ErrorMessageMode::WithPayload);
    module.set_error_message_mode(ErrorMessageMode::OneLine);
    let err = analysis_error_in(&mut module);
    assert_eq!(err.message(), "Table not found: missing_table [at 2:6]");
}

fn name_resolution_tables() -> Vec<TableDef> {
    vec![TableDef {
        name: "t".to_string(),
        columns: vec![
            ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Array(Box::new(ColumnType::Int64)),
            },
            ColumnDef {
                name: "b".to_string(),
                ty: ColumnType::Int64,
            },
        ],
    }]
}

// `a` is both a column of `t` and the alias of its UNNEST; only the strict mode
// insists on a qualifier for `b`'s sibling names.
const AMBIGUOUS_NAME_SQL: &str = "SELECT b FROM t, UNNEST(a)";

#[test]
fn name_resolution_mode_defaults_to_permissive() {
    let mut module = Module::new().unwrap();

    module
        .analyze_output_columns(AMBIGUOUS_NAME_SQL, &name_resolution_tables())
        .unwrap();
}

#[test]
fn strict_name_resolution_rejects_unqualified_alias() {
    let mut module = Module::new().unwrap();
    module.set_name_resolution_mode(NameResolutionMode::Strict);

    let err = module
        .analyze_output_columns(AMBIGUOUS_NAME_SQL, &name_resolution_tables())
        .unwrap_err();

    assert!(
        err.to_string().contains("strict name resolution mode"),
        "unexpected error: {err}"
    );
}

#[test]
fn name_resolution_mode_can_be_switched_back_to_default() {
    let mut module = Module::new().unwrap();
    module.set_name_resolution_mode(NameResolutionMode::Strict);
    assert!(
        module
            .analyze_output_columns(AMBIGUOUS_NAME_SQL, &name_resolution_tables())
            .is_err()
    );

    module.set_name_resolution_mode(NameResolutionMode::Default);
    module
        .analyze_output_columns(AMBIGUOUS_NAME_SQL, &name_resolution_tables())
        .unwrap();
}

// GRAPH_TABLE is a reservable keyword that is not reserved by default.
const RESERVABLE_SQL: &str = "SELECT 1 AS GRAPH_TABLE";

#[test]
fn reservable_keyword_is_unreserved_by_default() {
    let mut module = Module::new().unwrap();

    module.parse_statement(RESERVABLE_SQL).unwrap();
    module.analyze_statement(RESERVABLE_SQL).unwrap();
}

#[test]
fn enabling_reservable_keyword_reserves_it_for_parse_and_analyze() {
    let mut module = Module::new().unwrap();
    module.enable_reservable_keyword("GRAPH_TABLE", true);

    assert!(module.analyze_statement(RESERVABLE_SQL).is_err());
    assert!(module.parse_statement(RESERVABLE_SQL).is_err());
}

#[test]
fn reserved_keyword_survives_repeated_parses_and_later_analysis() {
    // Parsing consumes the reserved set of a shared LanguageOptions handle, so
    // the setting must hold across several parses and a following analysis.
    let mut module = Module::new().unwrap();
    module.enable_reservable_keyword("GRAPH_TABLE", true);

    for _ in 0..3 {
        assert!(module.parse_statement(RESERVABLE_SQL).is_err());
    }
    assert!(module.analyze_statement(RESERVABLE_SQL).is_err());
}

#[test]
fn reservable_keyword_can_be_unreserved_again() {
    let mut module = Module::new().unwrap();
    module.enable_reservable_keyword("GRAPH_TABLE", true);
    assert!(module.analyze_statement(RESERVABLE_SQL).is_err());

    module.enable_reservable_keyword("GRAPH_TABLE", false);
    module.analyze_statement(RESERVABLE_SQL).unwrap();
    module.parse_statement(RESERVABLE_SQL).unwrap();
}

#[test]
fn reservable_keyword_is_case_insensitive() {
    let mut module = Module::new().unwrap();
    module.enable_reservable_keyword("graph_table", true);

    assert!(module.analyze_statement(RESERVABLE_SQL).is_err());
}

#[test]
fn non_reservable_keyword_is_an_error_on_next_use() {
    let mut module = Module::new().unwrap();
    module.enable_reservable_keyword("SELECT", true);

    let err = module.analyze_statement("SELECT 1").unwrap_err();
    assert!(
        err.to_string().contains("Invalid keyword SELECT"),
        "unexpected error: {err}"
    );
    assert!(module.parse_statement("SELECT 1").is_err());
}

#[test]
fn enable_all_reservable_keywords_reserves_every_one() {
    let mut module = Module::new().unwrap();
    module.enable_all_reservable_keywords(true);

    assert!(module.analyze_statement(RESERVABLE_SQL).is_err());
    assert!(module.parse_statement(RESERVABLE_SQL).is_err());
}

#[test]
fn per_keyword_call_refines_enable_all_when_made_afterwards() {
    let mut module = Module::new().unwrap();
    module.enable_all_reservable_keywords(true);
    module.enable_reservable_keyword("GRAPH_TABLE", false);

    module.analyze_statement(RESERVABLE_SQL).unwrap();
    // The other reservable keywords stay reserved.
    assert!(
        module
            .analyze_statement("SELECT 1 AS MATCH_RECOGNIZE")
            .is_err()
    );
}

#[test]
fn enable_all_supersedes_earlier_per_keyword_calls() {
    let mut module = Module::new().unwrap();
    module.enable_reservable_keyword("GRAPH_TABLE", true);
    module.enable_all_reservable_keywords(false);

    module.analyze_statement(RESERVABLE_SQL).unwrap();
}

// Probes whose acceptance differs across language versions, measured against
// the guest: pipe syntax is only in the default maximum set, `PIVOT` arrived in
// 1.3, and `ARRAY_AGG(... LIMIT)` in 1.1.
const PIPE_SQL: &str = "FROM (SELECT 1 AS a) |> SELECT a";
const PIVOT_SQL: &str = "SELECT * FROM (SELECT 1 AS a) PIVOT(SUM(a) FOR a IN (1))";
const ARRAY_AGG_LIMIT_SQL: &str = "SELECT ARRAY_AGG(x LIMIT 1) FROM UNNEST([1, 2]) x";
const NUMERIC_SQL: &str = "SELECT CAST(1 AS NUMERIC)";

fn accepts(module: &mut Module, sql: &str) -> bool {
    module.analyze_statement(sql).is_ok()
}

#[test]
fn language_version_is_unset_by_default() {
    let mut module = Module::new().unwrap();

    assert!(accepts(&mut module, PIPE_SQL));
    assert!(accepts(&mut module, NUMERIC_SQL));
}

#[test]
fn current_version_drops_features_outside_the_release() {
    let mut module = Module::new().unwrap();
    module.set_language_version(LanguageVersion::Current);

    assert!(!accepts(&mut module, PIPE_SQL));
    assert!(!accepts(&mut module, NUMERIC_SQL));
    assert!(accepts(&mut module, PIVOT_SQL));
    assert!(accepts(&mut module, "SELECT 1"));
}

#[test]
fn older_versions_accept_less_syntax() {
    let expected = [
        (LanguageVersion::V1_0, false, false),
        (LanguageVersion::V1_1, true, false),
        (LanguageVersion::V1_2, true, false),
        (LanguageVersion::V1_3, true, true),
        (LanguageVersion::V1_4, true, true),
    ];
    for (version, array_agg_limit, pivot) in expected {
        let mut module = Module::new().unwrap();
        module.set_language_version(version);

        assert_eq!(
            accepts(&mut module, ARRAY_AGG_LIMIT_SQL),
            array_agg_limit,
            "{version:?}"
        );
        assert_eq!(accepts(&mut module, PIVOT_SQL), pivot, "{version:?}");
    }
}

#[test]
fn language_version_applies_to_parse_as_well_as_analysis() {
    let mut module = Module::new().unwrap();
    module.parse_statement(PIPE_SQL).unwrap();

    module.set_language_version(LanguageVersion::Current);

    assert!(module.parse_statement(PIPE_SQL).is_err());
}

#[test]
fn language_version_can_be_changed_after_use() {
    let mut module = Module::new().unwrap();
    module.set_language_version(LanguageVersion::V1_0);
    assert!(!accepts(&mut module, PIVOT_SQL));

    module.set_language_version(LanguageVersion::V1_3);

    assert!(accepts(&mut module, PIVOT_SQL));
}

#[test]
fn disabling_features_keeps_the_version_restriction() {
    // Subtracting from the version's set must not fall back to the maximum set.
    let mut module = Module::new().unwrap();
    module.set_language_version(LanguageVersion::V1_3);
    module.disable_language_features(&[LanguageFeature::AnalyticFunctions]);

    assert!(accepts(&mut module, PIVOT_SQL));
    assert!(!accepts(&mut module, NUMERIC_SQL));
}

#[test]
fn disabling_features_works_whichever_call_comes_first() {
    let mut module = Module::new().unwrap();
    module.disable_language_features(&[LanguageFeature::AnalyticFunctions]);
    module.set_language_version(LanguageVersion::V1_3);

    assert!(accepts(&mut module, PIVOT_SQL));
    assert!(!accepts(&mut module, NUMERIC_SQL));
}

#[test]
fn enable_only_features_override_the_version_entirely() {
    let mut module = Module::new().unwrap();
    module.set_language_version(LanguageVersion::V1_3);
    module.enable_only_language_features(&[LanguageFeature::NumericType]);

    // The explicit feature is on, and the version's own features are gone.
    assert!(accepts(&mut module, NUMERIC_SQL));
    assert!(!accepts(&mut module, PIVOT_SQL));
}

#[test]
fn language_version_coexists_with_reservable_keywords() {
    // Reserved keywords make every parse build a fresh handle; the version must
    // be re-applied to each one and the keyword must stay reserved.
    let mut module = Module::new().unwrap();
    module.set_language_version(LanguageVersion::V1_3);
    module.enable_reservable_keyword("GRAPH_TABLE", true);

    for _ in 0..3 {
        assert!(module.parse_statement(RESERVABLE_SQL).is_err());
        assert!(module.parse_statement(PIPE_SQL).is_err());
    }
    assert!(module.analyze_statement(RESERVABLE_SQL).is_err());
    assert!(accepts(&mut module, PIVOT_SQL));
}

#[test]
fn language_version_coexists_with_name_resolution_mode() {
    let mut module = Module::new().unwrap();
    module.set_language_version(LanguageVersion::Current);
    module.set_name_resolution_mode(NameResolutionMode::Strict);

    assert!(
        module
            .analyze_output_columns(AMBIGUOUS_NAME_SQL, &name_resolution_tables())
            .is_err()
    );
    assert!(!accepts(&mut module, PIPE_SQL));
}

#[test]
fn overloaded_function_picks_the_signature_by_argument_types() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("my_abs")
                .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64))
                .with_signature(SignatureDef::new([ColumnType::String], ColumnType::Bool)),
        ],
        ..Catalog::default()
    };

    let columns = module
        .analyze_output_columns_in("SELECT my_abs(1) AS a, my_abs('x') AS b", &catalog)
        .unwrap();
    assert_eq!(columns.len(), 2);
    assert_eq!(columns[0].type_name(), "INT64");
    assert_eq!(columns[1].type_name(), "BOOL");

    assert!(
        module
            .analyze_statement_in("SELECT my_abs(TRUE)", &catalog)
            .is_err(),
        "an argument type matching no overload must not resolve",
    );
}

#[test]
fn optional_argument_may_be_omitted_in_a_call() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("opt").with_signature(
                SignatureDef::new([ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Required,
                        ArgumentCardinality::Optional,
                    ]),
            ),
        ],
        ..Catalog::default()
    };

    assert!(
        module
            .analyze_statement_in("SELECT opt(1)", &catalog)
            .is_ok()
    );
    assert!(
        module
            .analyze_statement_in("SELECT opt(1, 2)", &catalog)
            .is_ok()
    );
    assert!(
        module
            .analyze_statement_in("SELECT opt()", &catalog)
            .is_err(),
        "the required argument must still be mandatory",
    );
    assert!(
        module
            .analyze_statement_in("SELECT opt(1, 2, 3)", &catalog)
            .is_err(),
        "an optional argument occurs at most once",
    );
}

#[test]
fn repeated_argument_accepts_zero_or_more_occurrences() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("rep").with_signature(
                SignatureDef::new([ColumnType::String, ColumnType::Int64], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Required,
                        ArgumentCardinality::Repeated,
                    ]),
            ),
        ],
        ..Catalog::default()
    };

    for sql in [
        "SELECT rep('a')",
        "SELECT rep('a', 1)",
        "SELECT rep('a', 1, 2, 3)",
    ] {
        assert!(module.analyze_statement_in(sql, &catalog).is_ok(), "{sql}");
    }
    assert!(
        module
            .analyze_statement_in("SELECT rep('a', 'b')", &catalog)
            .is_err(),
        "repeated occurrences are still type-checked",
    );
}

#[test]
fn optional_template_argument_may_be_omitted() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("tpl").with_signature(
                SignatureDef::new(
                    [ArgumentType::Any(1), ArgumentType::Any(1)],
                    ArgumentType::Any(1),
                )
                .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Optional]),
            ),
        ],
        ..Catalog::default()
    };
    assert!(
        module
            .analyze_statement_in("SELECT tpl('x')", &catalog)
            .is_ok()
    );
    assert!(
        module
            .analyze_statement_in("SELECT tpl('x', 'y')", &catalog)
            .is_ok()
    );
}

#[test]
fn cardinalities_must_match_the_argument_count() {
    let mut module = Module::new().unwrap();
    let catalog =
        Catalog {
            functions: vec![FunctionDef::new("bad").with_signature(
                SignatureDef::new([ColumnType::Int64], ColumnType::Int64).with_cardinalities([
                    ArgumentCardinality::Required,
                    ArgumentCardinality::Optional,
                ]),
            )],
            ..Catalog::default()
        };
    let err = module
        .analyze_statement_in("SELECT bad(1)", &catalog)
        .unwrap_err();
    assert!(
        matches!(&err, Error::Protocol(msg) if msg.contains("1 arguments but 2 cardinalities")),
        "{err:?}"
    );
}

#[test]
fn non_required_argument_of_a_range_map_or_proto_type_is_rejected() {
    for ty in [
        ColumnType::Range(Box::new(ColumnType::Date)),
        ColumnType::Map(Box::new(ColumnType::String), Box::new(ColumnType::Int64)),
        ColumnType::Proto("my.Msg".to_owned()),
    ] {
        let mut module = Module::new().unwrap();
        let catalog = Catalog {
            functions: vec![
                FunctionDef::new("f").with_signature(
                    SignatureDef::new([ty.clone()], ColumnType::Int64)
                        .with_cardinalities([ArgumentCardinality::Optional]),
                ),
            ],
            ..Catalog::default()
        };
        // `SELECT 1` never calls `f`, so the failure comes from registering it.
        let err = module
            .analyze_statement_in("SELECT 1", &catalog)
            .unwrap_err();
        assert!(
            matches!(&err, Error::Protocol(msg) if msg.contains("range, map or proto")),
            "{ty:?}: {err:?}",
        );
    }
}

fn int_array() -> ColumnType {
    ColumnType::Array(Box::new(ColumnType::Int64))
}

fn struct_a() -> ColumnType {
    ColumnType::Struct(vec![StructField {
        name: "a".to_owned(),
        ty: ColumnType::Int64,
    }])
}

#[test]
fn optional_and_repeated_array_and_struct_arguments_resolve() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("oa").with_signature(
                SignatureDef::new([ColumnType::Int64, int_array()], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Required,
                        ArgumentCardinality::Optional,
                    ]),
            ),
            FunctionDef::new("ra").with_signature(
                SignatureDef::new([ColumnType::Int64, int_array()], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Required,
                        ArgumentCardinality::Repeated,
                    ]),
            ),
            FunctionDef::new("os").with_signature(
                SignatureDef::new([ColumnType::Int64, struct_a()], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Required,
                        ArgumentCardinality::Optional,
                    ]),
            ),
            FunctionDef::new("rs").with_signature(
                SignatureDef::new([ColumnType::Int64, struct_a()], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Required,
                        ArgumentCardinality::Repeated,
                    ]),
            ),
        ],
        ..Catalog::default()
    };
    for sql in [
        "SELECT oa(1)",
        "SELECT oa(1, [2, 3])",
        "SELECT ra(1)",
        "SELECT ra(1, [2], [3, 4])",
        "SELECT os(1)",
        "SELECT os(1, STRUCT(5 AS a))",
        "SELECT rs(1)",
        "SELECT rs(1, STRUCT(5), STRUCT(6 AS a))",
    ] {
        assert!(module.analyze_statement_in(sql, &catalog).is_ok(), "{sql}");
    }
    for sql in ["SELECT oa(1, ['x'])", "SELECT os(1, STRUCT('x' AS a))"] {
        assert!(module.analyze_statement_in(sql, &catalog).is_err(), "{sql}");
    }
}

/// A one-optional-argument catalog whose argument has `ty` and `default`.
fn default_catalog(ty: impl Into<ArgumentType>, default: DefaultValue) -> Catalog {
    Catalog {
        functions: vec![
            FunctionDef::new("nd").with_signature(
                SignatureDef::new([ty], ColumnType::Int64)
                    .with_cardinalities([ArgumentCardinality::Optional])
                    .with_argument_options([ArgumentOptions {
                        default: Some(default),
                        ..named("y")
                    }]),
            ),
        ],
        ..Catalog::default()
    }
}

#[test]
fn omitted_argument_takes_a_date_timestamp_or_numeric_default() {
    let mut module = Module::new().unwrap();
    let cases = [
        (
            ColumnType::Date,
            DefaultValue::Date(18262),
            LiteralValue::Date(18262),
        ),
        (
            ColumnType::Timestamp,
            DefaultValue::Timestamp {
                seconds: 1_577_836_800,
                nanos: 0,
            },
            LiteralValue::Timestamp(1_577_836_800_000_000),
        ),
        (
            ColumnType::Numeric,
            DefaultValue::Numeric("1.5".to_owned()),
            LiteralValue::Numeric("1.5".to_owned()),
        ),
        (
            ColumnType::Numeric,
            DefaultValue::Numeric("-123456.000000001".to_owned()),
            LiteralValue::Numeric("-123456.000000001".to_owned()),
        ),
        (
            ColumnType::Numeric,
            DefaultValue::Numeric("0".to_owned()),
            LiteralValue::Numeric("0".to_owned()),
        ),
    ];
    for (ty, default, expected) in cases {
        let catalog = default_catalog(ty.clone(), default.clone());
        assert_eq!(
            call_literals(&mut module, "SELECT nd()", &catalog),
            [expected],
            "{ty:?} {default:?}",
        );
    }
}

#[test]
fn bignumeric_default_is_accepted_by_the_engine() {
    // `LiteralValue` has no BIGNUMERIC variant, so only acceptance is observable;
    // the byte encoding is unit-tested in `decimal.rs`.
    let mut module = Module::new().unwrap();
    for text in ["1.5", "-0.00000000000000000000000000000000000001"] {
        let catalog = default_catalog(
            ColumnType::BigNumeric,
            DefaultValue::BigNumeric(text.to_owned()),
        );
        assert!(
            module.analyze_statement_in("SELECT nd()", &catalog).is_ok(),
            "{text}"
        );
    }
}

#[test]
fn omitted_argument_takes_an_array_or_struct_default() {
    let mut module = Module::new().unwrap();
    let element = ColumnType::Int64;
    let catalog = default_catalog(
        int_array(),
        DefaultValue::Array {
            element: element.clone(),
            values: vec![DefaultValue::Int64(1), DefaultValue::Int64(2)],
        },
    );
    assert_eq!(
        call_literals(&mut module, "SELECT nd()", &catalog),
        [LiteralValue::Array(vec![
            LiteralValue::Int64(1),
            LiteralValue::Int64(2)
        ])],
    );
    let catalog = default_catalog(
        int_array(),
        DefaultValue::Array {
            element,
            values: vec![],
        },
    );
    assert_eq!(
        call_literals(&mut module, "SELECT nd()", &catalog),
        [LiteralValue::Array(vec![])],
    );
    let catalog = default_catalog(
        struct_a(),
        DefaultValue::Struct(vec![("a".to_owned(), DefaultValue::Int64(5))]),
    );
    assert_eq!(
        call_literals(&mut module, "SELECT nd()", &catalog),
        [LiteralValue::Struct(vec![(
            "a".to_owned(),
            LiteralValue::Int64(5)
        )])],
    );
    // A named call overrides the default.
    assert_eq!(
        call_literals(&mut module, "SELECT nd(y => STRUCT(9 AS a))", &catalog).len(),
        1,
    );
}

#[test]
fn default_of_the_wrong_composite_type_is_rejected() {
    let mut module = Module::new().unwrap();
    let catalog = default_catalog(
        int_array(),
        DefaultValue::Array {
            element: ColumnType::String,
            values: vec![DefaultValue::String("s".to_owned())],
        },
    );
    assert!(matches!(
        module.analyze_statement_in("SELECT nd()", &catalog),
        Err(Error::GoogleSql(_))
    ));
}

#[test]
fn malformed_numeric_defaults_are_rejected() {
    let mut module = Module::new().unwrap();
    let catalog = default_catalog(ColumnType::Numeric, DefaultValue::Numeric("1".to_owned()));
    assert!(module.analyze_statement_in("SELECT nd()", &catalog).is_ok());
    for text in ["", "abc", "1.2.3", "--1", "1e5", "0.0000000001"] {
        let catalog = default_catalog(ColumnType::Numeric, DefaultValue::Numeric(text.to_owned()));
        let result = module.analyze_statement_in("SELECT nd()", &catalog);
        assert!(
            matches!(result, Err(Error::Protocol(_))),
            "{text:?}: {result:?}",
        );
    }
    let too_big = "9".repeat(40);
    let catalog = default_catalog(ColumnType::Numeric, DefaultValue::Numeric(too_big));
    assert!(
        module
            .analyze_statement_in("SELECT nd()", &catalog)
            .is_err()
    );
}

#[test]
fn template_argument_default_sets_its_type_from_the_default() {
    let mut module = Module::new().unwrap();
    let cases = [
        (
            ArgumentType::Any(1),
            DefaultValue::Int64(7),
            LiteralValue::Int64(7),
        ),
        (
            ArgumentType::Arbitrary,
            DefaultValue::Int64(7),
            LiteralValue::Int64(7),
        ),
        (
            ArgumentType::Any(1),
            DefaultValue::Date(18262),
            LiteralValue::Date(18262),
        ),
        (
            ArgumentType::Any(1),
            DefaultValue::Array {
                element: ColumnType::Int64,
                values: vec![DefaultValue::Int64(1)],
            },
            LiteralValue::Array(vec![LiteralValue::Int64(1)]),
        ),
        (
            ArgumentType::ArrayAny(1),
            DefaultValue::Array {
                element: ColumnType::Int64,
                values: vec![],
            },
            LiteralValue::Array(vec![]),
        ),
        (
            ArgumentType::Any(1),
            DefaultValue::Struct(vec![("a".to_owned(), DefaultValue::String("s".to_owned()))]),
            LiteralValue::Struct(vec![("a".to_owned(), LiteralValue::String("s".to_owned()))]),
        ),
    ];
    for (ty, default, expected) in cases {
        let catalog = default_catalog(ty.clone(), default.clone());
        assert_eq!(
            call_literals(&mut module, "SELECT nd()", &catalog),
            [expected],
            "{ty:?} {default:?}",
        );
    }
}

#[test]
fn required_argument_after_an_optional_one_is_rejected_by_googlesql() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("bad").with_signature(
                SignatureDef::new([ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Optional,
                        ArgumentCardinality::Required,
                    ]),
            ),
        ],
        ..Catalog::default()
    };
    let err = module
        .analyze_statement_in("SELECT bad(1, 2)", &catalog)
        .unwrap_err();
    assert!(
        matches!(&err, Error::GoogleSql(e) if e.to_string().contains("Optional arguments must be at the end")),
        "{err:?}",
    );
}

#[test]
fn function_without_signatures_is_rejected() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![FunctionDef::new("empty")],
        ..Catalog::default()
    };
    // `SELECT 1` never calls `empty`, so the rejection comes from registering it.
    let err = module
        .analyze_statement_in("SELECT 1", &catalog)
        .unwrap_err();
    assert!(
        matches!(&err, Error::Protocol(msg) if msg.contains("`empty` has no signatures")),
        "{err:?}"
    );
}

/// Output column type names of `sql` under a catalog holding only `function`.
fn template_result(function: FunctionDef, sql: &str) -> Result<Vec<String>, googlesql::Error> {
    let mut module = Module::new()?;
    let catalog = Catalog {
        functions: vec![function],
        ..Catalog::default()
    };
    module
        .analyze_output_columns_in(sql, &catalog)
        .map(|columns| columns.iter().map(|c| c.type_name().to_owned()).collect())
}

fn identity() -> FunctionDef {
    FunctionDef::scalar("f", [ArgumentType::Any(1)], ArgumentType::Any(1))
}

#[test]
fn any_type_return_follows_the_argument_type() {
    for (sql, expected) in [
        ("SELECT f(1) AS r", "INT64"),
        ("SELECT f('x') AS r", "STRING"),
        ("SELECT f([1, 2]) AS r", "ARRAY<INT64>"),
        ("SELECT f(1.5) AS r", "DOUBLE"),
    ] {
        assert_eq!(
            template_result(identity(), sql).unwrap(),
            [expected],
            "{sql}"
        );
    }
}

#[test]
fn array_template_binds_the_element_type() {
    let first = FunctionDef::scalar("f", [ArgumentType::ArrayAny(1)], ArgumentType::Any(1));
    assert_eq!(
        template_result(first.clone(), "SELECT f(['a']) AS r").unwrap(),
        ["STRING"]
    );
    assert!(
        template_result(first, "SELECT f(1) AS r").is_err(),
        "a non-array argument must not match ARRAY<T>",
    );

    let wrap = FunctionDef::scalar("f", [ArgumentType::Any(1)], ArgumentType::ArrayAny(1));
    assert_eq!(
        template_result(wrap, "SELECT f('a') AS r").unwrap(),
        ["ARRAY<STRING>"]
    );
}

#[test]
fn shared_template_index_must_bind_one_type() {
    let pair = FunctionDef::scalar(
        "f",
        [ArgumentType::Any(1), ArgumentType::Any(1)],
        ArgumentType::Any(1),
    );
    assert_eq!(
        template_result(pair.clone(), "SELECT f(1, 2) AS r").unwrap(),
        ["INT64"]
    );
    // Numeric arguments unify to their common supertype; NULL adopts the other's type.
    assert_eq!(
        template_result(pair.clone(), "SELECT f(1, 2.5) AS r").unwrap(),
        ["DOUBLE"]
    );
    assert_eq!(
        template_result(pair.clone(), "SELECT f(NULL, 2) AS r").unwrap(),
        ["INT64"]
    );
    let err = template_result(pair, "SELECT f(1, 'a') AS r").unwrap_err();
    assert!(
        err.to_string().contains("common supertype"),
        "unexpected error: {err}",
    );

    // Distinct indexes bind independently.
    let independent = FunctionDef::scalar(
        "f",
        [ArgumentType::Any(1), ArgumentType::Any(2)],
        ArgumentType::Any(2),
    );
    assert_eq!(
        template_result(independent, "SELECT f(1, 'a') AS r").unwrap(),
        ["STRING"]
    );
}

#[test]
fn fixed_and_template_arguments_mix() {
    let nth = FunctionDef::scalar(
        "f",
        [ArgumentType::ArrayAny(1), ColumnType::Int64.into()],
        ArgumentType::Any(1),
    );
    assert_eq!(
        template_result(nth.clone(), "SELECT f(['a'], 0) AS r").unwrap(),
        ["STRING"]
    );
    assert!(template_result(nth, "SELECT f(['a'], 'x') AS r").is_err());
}

#[test]
fn template_return_type_must_appear_in_the_arguments() {
    let unbound = FunctionDef::scalar("f", [ColumnType::Int64], ArgumentType::Any(1));
    let err = template_result(unbound, "SELECT f(1) AS r").unwrap_err();
    assert!(
        err.to_string()
            .contains("must match an argument type template"),
        "unexpected error: {err}",
    );
}

#[test]
fn kind_templates_accept_only_their_kind() {
    let st = FunctionDef::scalar("f", [ArgumentType::StructAny], ColumnType::Int64);
    assert_eq!(
        template_result(st.clone(), "SELECT f(STRUCT(1 AS a)) AS r").unwrap(),
        ["INT64"]
    );
    assert!(template_result(st, "SELECT f(1) AS r").is_err());

    let arbitrary = FunctionDef::scalar("f", [ArgumentType::Arbitrary], ColumnType::Int64);
    assert_eq!(
        template_result(arbitrary, "SELECT f('x') AS r").unwrap(),
        ["INT64"]
    );

    let range = FunctionDef::scalar("f", [ArgumentType::RangeAny], ArgumentType::Any(1));
    assert_eq!(
        template_result(
            range,
            "SELECT f(RANGE<DATE> '[2020-01-01, 2021-01-01)') AS r"
        )
        .unwrap(),
        ["DATE"]
    );
}

#[test]
fn higher_template_indexes_work() {
    let f = FunctionDef::scalar(
        "f",
        [ArgumentType::Any(5), ArgumentType::ArrayAny(5)],
        ArgumentType::Any(5),
    );
    assert_eq!(
        template_result(f, "SELECT f('a', ['b']) AS r").unwrap(),
        ["STRING"]
    );
}

#[test]
fn out_of_range_template_index_is_rejected() {
    for n in [0, 6] {
        let f = FunctionDef::scalar("f", [ArgumentType::Any(n)], ColumnType::Int64);
        assert!(
            matches!(
                template_result(f, "SELECT 1"),
                Err(googlesql::Error::Protocol(_))
            ),
            "Any({n}) must be rejected",
        );
    }
}

#[test]
fn template_overloads_coexist_with_fixed_ones() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("f")
                .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::String))
                .with_signature(SignatureDef::new(
                    [ArgumentType::ArrayAny(1)],
                    ArgumentType::Any(1),
                )),
        ],
        ..Catalog::default()
    };
    let columns = module
        .analyze_output_columns_in("SELECT f(1) AS a, f([TRUE]) AS b", &catalog)
        .unwrap();
    assert_eq!(columns[0].type_name(), "STRING");
    assert_eq!(columns[1].type_name(), "BOOL");
}

/// A catalog function whose name collides with a builtin, or with another
/// function in the same catalog, is an `Error` rather than a guest abort, and
/// does not poison the instance.
#[test]
fn colliding_function_names_are_errors_and_do_not_poison() {
    common::assert_colliding_function_names_are_errors(Module::new);
}

/// A catalog entry registered twice in one namespace (tables, constants, TVFs,
/// procedures, connections, types, enums, property graphs, sub-catalogs, graph
/// labels) is an `Error` rather than a guest abort, and does not poison the instance.
#[test]
fn colliding_catalog_names_are_errors_and_do_not_poison() {
    common::assert_colliding_catalog_names_are_errors(Module::new);
}

/// `FunctionKind::Analytic` and the `FunctionOptions` flags change what the
/// analyzer accepts, and a scalar function with OVER is an error, not an abort.
#[test]
fn function_options_change_analysis() {
    common::assert_function_options_change_analysis(Module::new);
}

/// Each exposed `FunctionSignatureOptions` field changes which overload the
/// analyzer picks (or reports).
#[test]
fn function_signature_options_change_analysis() {
    common::assert_function_signature_options_change_analysis(Module::new);
}

fn catalog_with_table_t(column_type: ColumnType) -> Catalog {
    Catalog {
        tables: vec![TableDef {
            name: "t".into(),
            columns: vec![ColumnDef {
                name: "a".into(),
                ty: column_type,
            }],
        }],
        ..Catalog::default()
    }
}

/// `kind` plus every descendant kind, depth first: a structural fingerprint of a
/// resolved tree that does not depend on `ResolvedNode` being comparable.
fn tree_shape(node: &googlesql::ResolvedNode) -> Vec<String> {
    let mut shape = vec![node.kind().to_owned()];
    for child in node.children() {
        shape.extend(tree_shape(child));
    }
    shape
}

#[test]
fn analyze_statements_in_resolves_every_statement_against_the_catalog() {
    let mut module = Module::new().unwrap();
    let catalog = catalog_with_table_t(ColumnType::Int64);

    let count = module
        .analyze_statements_in("SELECT a FROM t; SELECT COUNT(*) FROM t", &catalog)
        .unwrap();
    assert_eq!(count, 2);

    // A later statement that does not resolve fails the whole call, not just
    // that statement, and the module stays usable.
    let result = module.analyze_statements_in("SELECT a FROM t; SELECT a FROM missing", &catalog);
    assert!(matches!(result, Err(Error::GoogleSql(_))), "got {result:?}");
    assert_eq!(
        module.analyze_statements_in("SELECT 1", &catalog).unwrap(),
        1
    );
}

#[test]
fn undeclared_parameter_types_in_infers_the_type_from_a_catalog_column() {
    let mut module = Module::new().unwrap();

    // The inferred type follows the catalog column the `?` is compared with, so
    // the same SQL yields different types against different catalogs.
    for (column_type, expected) in [
        (ColumnType::Int64, "INT64"),
        (ColumnType::String, "STRING"),
        (ColumnType::Bool, "BOOL"),
    ] {
        let types = module
            .undeclared_parameter_types_in(
                "SELECT a FROM t WHERE a = ?",
                &catalog_with_table_t(column_type),
            )
            .unwrap();
        assert_eq!(types, vec![expected]);
    }

    let result = module.undeclared_parameter_types_in("SELECT ? FROM missing", &Catalog::default());
    assert!(matches!(result, Err(Error::GoogleSql(_))), "got {result:?}");
}

#[test]
fn referenced_tables_in_reports_only_the_columns_read() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        tables: vec![TableDef {
            name: "t".into(),
            columns: ["a", "b", "c"]
                .map(|name| ColumnDef {
                    name: name.into(),
                    ty: ColumnType::Int64,
                })
                .to_vec(),
        }],
        ..Catalog::default()
    };

    let refs = module
        .referenced_tables_in("SELECT c, a FROM t", &catalog)
        .unwrap();

    // Column pruning applies on the catalog path too: `b` is never read.
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].name(), "t");
    let mut columns = refs[0].columns().to_vec();
    columns.sort();
    assert_eq!(columns, ["a", "c"]);

    let result = module.referenced_tables_in("SELECT x FROM missing", &catalog);
    assert!(matches!(result, Err(Error::GoogleSql(_))), "got {result:?}");
}

#[test]
fn resolved_tree_in_matches_the_table_slice_form() {
    let mut module = Module::new().unwrap();
    let catalog = catalog_with_table_t(ColumnType::Int64);
    let sql = "SELECT a + 1 FROM t WHERE a > 0";

    let via_catalog = module.resolved_tree_in(sql, &catalog).unwrap().unwrap();
    let via_tables = module.resolved_tree(sql, &catalog.tables).unwrap().unwrap();

    assert_eq!(tree_shape(&via_catalog), tree_shape(&via_tables));
    assert!(
        tree_shape(&via_catalog)
            .iter()
            .any(|kind| kind.contains("FilterScan")),
        "the WHERE clause must show up as a filter scan: {:?}",
        tree_shape(&via_catalog)
    );
}

/// One statement per `StatementKind`, all valid against a catalog with `t(a)`.
fn statement_kind_samples() -> [(StatementKind, &'static str); 12] {
    [
        (StatementKind::Query, "SELECT a FROM t"),
        (StatementKind::Insert, "INSERT INTO t (a) VALUES (1)"),
        (StatementKind::Update, "UPDATE t SET a = 1 WHERE true"),
        (StatementKind::Delete, "DELETE FROM t WHERE true"),
        (
            StatementKind::Merge,
            "MERGE t AS x USING t AS y ON x.a = y.a WHEN MATCHED THEN DELETE",
        ),
        (StatementKind::CreateTable, "CREATE TABLE n (a INT64)"),
        (
            StatementKind::CreateTableAsSelect,
            "CREATE TABLE n AS SELECT a FROM t",
        ),
        (
            StatementKind::CreateView,
            "CREATE VIEW v AS SELECT a FROM t",
        ),
        (
            StatementKind::CreateMaterializedView,
            "CREATE MATERIALIZED VIEW v AS SELECT a FROM t",
        ),
        (
            StatementKind::CreateExternalTable,
            "CREATE EXTERNAL TABLE e (a INT64) OPTIONS ()",
        ),
        (
            StatementKind::CreateFunction,
            "CREATE FUNCTION f(x INT64) AS (x)",
        ),
        (
            StatementKind::CreateRowAccessPolicy,
            "CREATE ROW ACCESS POLICY p ON t GRANT TO ('user:a@b.c') FILTER USING (true)",
        ),
    ]
}

#[test]
fn each_statement_kind_admits_exactly_its_own_statements() {
    let catalog = catalog_with_table_t(ColumnType::Int64);
    let samples = statement_kind_samples();
    let mut module = Module::new().unwrap();

    for (kind, sql) in samples {
        // Guard the oracle: the sample is valid when nothing is restricted.
        module.set_supported_statement_kinds(&[]);
        module
            .analyze_statement_in(sql, &catalog)
            .unwrap_or_else(|e| panic!("sample for {kind:?} must be valid: {e}"));

        // Allowing only `kind` admits it ...
        module.set_supported_statement_kinds(&[kind]);
        assert!(
            module.analyze_statement_in(sql, &catalog).is_ok(),
            "{kind:?} must admit its own statement"
        );

        // ... while every other kind's wire id is a different statement, so a
        // mis-mapped id (one kind routed to another's id) is caught here.
        //
        // A query is the exception: upstream admits `SELECT` whenever any kind is
        // restricted, so it is neither rejected here nor a proof of `kind`'s id.
        for (other, other_sql) in samples
            .iter()
            .filter(|(other, _)| *other != kind && *other != StatementKind::Query)
        {
            let result = module.analyze_statement_in(other_sql, &catalog);
            assert!(
                matches!(result, Err(Error::GoogleSql(_))),
                "allowing only {kind:?} must reject the {other:?} statement, got {result:?}"
            );
        }
    }
}

#[test]
fn each_language_feature_gates_its_own_syntax() {
    // (feature, SQL that needs it); the catalog supplies `t(a INT64)`.
    let cases = [
        (
            LanguageFeature::AnalyticFunctions,
            "SELECT SUM(a) OVER () FROM t",
        ),
        (
            LanguageFeature::Tablesample,
            "SELECT a FROM t TABLESAMPLE BERNOULLI (10 PERCENT)",
        ),
        (LanguageFeature::NumericType, "SELECT NUMERIC '1'"),
        (LanguageFeature::Geography, "SELECT CAST(NULL AS GEOGRAPHY)"),
        (LanguageFeature::JsonType, "SELECT JSON '1'"),
        (LanguageFeature::IntervalType, "SELECT INTERVAL 1 DAY"),
    ];
    let catalog = catalog_with_table_t(ColumnType::Int64);
    let mut module = Module::new().unwrap();

    for (feature, sql) in cases {
        module.enable_only_language_features(&[feature]);
        let enabled = module.analyze_statement_in(sql, &catalog);
        assert!(
            enabled.is_ok(),
            "{feature:?} alone must admit {sql}: {enabled:?}"
        );

        module.enable_only_language_features(&[]);
        let disabled = module.analyze_statement_in(sql, &catalog);
        assert!(
            matches!(disabled, Err(Error::GoogleSql(_))),
            "without {feature:?}, {sql} must be rejected, got {disabled:?}"
        );
    }
}

fn named_catalog(
    arguments: [ColumnType; 2],
    cardinalities: [ArgumentCardinality; 2],
    options: [ArgumentOptions; 2],
) -> Catalog {
    Catalog {
        functions: vec![
            FunctionDef::new("nd").with_signature(
                SignatureDef::new(arguments, ColumnType::Int64)
                    .with_cardinalities(cardinalities)
                    .with_argument_options(options),
            ),
        ],
        ..Catalog::default()
    }
}

fn named(name: &str) -> ArgumentOptions {
    ArgumentOptions {
        name: Some(name.to_owned()),
        ..ArgumentOptions::default()
    }
}

/// The literal values of the arguments of the first function call in `sql`.
fn call_literals(module: &mut Module, sql: &str, catalog: &Catalog) -> Vec<LiteralValue> {
    fn find(node: &ResolvedNode) -> Option<&ResolvedNode> {
        if node.kind() == "ResolvedFunctionCall" {
            return Some(node);
        }
        node.children().iter().find_map(find)
    }
    let tree = module.resolved_tree_in(sql, catalog).unwrap().unwrap();
    find(&tree)
        .unwrap()
        .children()
        .iter()
        .filter_map(|argument| argument.literal_value().cloned())
        .collect()
}

#[test]
fn named_arguments_resolve_by_name_in_any_order() {
    let mut module = Module::new().unwrap();
    let catalog = named_catalog(
        [ColumnType::Int64, ColumnType::Int64],
        [ArgumentCardinality::Required, ArgumentCardinality::Required],
        [named("x"), named("y")],
    );
    for sql in [
        "SELECT nd(1, 2)",
        "SELECT nd(1, y => 2)",
        "SELECT nd(x => 1, y => 2)",
        "SELECT nd(y => 2, x => 1)",
    ] {
        assert_eq!(
            call_literals(&mut module, sql, &catalog),
            [LiteralValue::Int64(1), LiteralValue::Int64(2)],
            "{sql}"
        );
    }
    assert!(
        module
            .analyze_statement_in("SELECT nd(x => 1, z => 2)", &catalog)
            .is_err(),
        "an unknown argument name must not resolve",
    );
}

#[test]
fn named_only_argument_rejects_a_positional_call() {
    let mut module = Module::new().unwrap();
    let catalog = named_catalog(
        [ColumnType::Int64, ColumnType::Int64],
        [ArgumentCardinality::Required, ArgumentCardinality::Required],
        [
            named("x"),
            ArgumentOptions {
                named_kind: NamedArgumentKind::NamedOnly,
                ..named("y")
            },
        ],
    );
    assert!(
        module
            .analyze_statement_in("SELECT nd(1, y => 2)", &catalog)
            .is_ok()
    );
    assert!(
        module
            .analyze_statement_in("SELECT nd(1, 2)", &catalog)
            .is_err(),
        "a named-only argument cannot be passed by position",
    );
}

#[test]
fn named_kind_without_a_name_is_rejected() {
    for named_kind in [
        NamedArgumentKind::NamedOnly,
        NamedArgumentKind::PositionalOnly,
    ] {
        let mut module = Module::new().unwrap();
        let catalog = named_catalog(
            [ColumnType::Int64, ColumnType::Int64],
            [ArgumentCardinality::Required, ArgumentCardinality::Required],
            [
                ArgumentOptions {
                    named_kind,
                    ..ArgumentOptions::default()
                },
                named("y"),
            ],
        );
        assert!(
            module
                .analyze_statement_in("SELECT nd(1, 2)", &catalog)
                .is_err(),
            "{named_kind:?} without a name must be rejected, not silently dropped",
        );
    }
}

#[test]
fn omitted_optional_argument_takes_its_default() {
    let mut module = Module::new().unwrap();
    let catalog = named_catalog(
        [ColumnType::Int64, ColumnType::Int64],
        [ArgumentCardinality::Required, ArgumentCardinality::Optional],
        [
            named("x"),
            ArgumentOptions {
                default: Some(DefaultValue::Int64(7)),
                ..named("y")
            },
        ],
    );
    assert_eq!(
        call_literals(&mut module, "SELECT nd(1)", &catalog),
        [LiteralValue::Int64(1), LiteralValue::Int64(7)],
    );
    assert_eq!(
        call_literals(&mut module, "SELECT nd(x => 1)", &catalog),
        [LiteralValue::Int64(1), LiteralValue::Int64(7)],
    );
    assert_eq!(
        call_literals(&mut module, "SELECT nd(1, y => 2)", &catalog),
        [LiteralValue::Int64(1), LiteralValue::Int64(2)],
    );
}

#[test]
fn unnamed_optional_argument_may_have_a_default() {
    let mut module = Module::new().unwrap();
    let catalog = named_catalog(
        [ColumnType::String, ColumnType::String],
        [ArgumentCardinality::Required, ArgumentCardinality::Optional],
        [
            ArgumentOptions::default(),
            ArgumentOptions {
                default: Some(DefaultValue::String("d".to_owned())),
                ..ArgumentOptions::default()
            },
        ],
    );
    assert_eq!(
        call_literals(&mut module, "SELECT nd('a')", &catalog),
        [
            LiteralValue::String("a".to_owned()),
            LiteralValue::String("d".to_owned())
        ],
    );
}

#[test]
fn default_requires_an_optional_argument() {
    let mut module = Module::new().unwrap();
    let catalog = named_catalog(
        [ColumnType::Int64, ColumnType::Int64],
        [ArgumentCardinality::Required, ArgumentCardinality::Required],
        [
            named("x"),
            ArgumentOptions {
                default: Some(DefaultValue::Int64(7)),
                ..named("y")
            },
        ],
    );
    assert!(matches!(
        module.analyze_statement_in("SELECT nd(1, 2)", &catalog),
        Err(Error::Protocol(_))
    ));
}

#[test]
fn argument_options_must_match_the_argument_count() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("nd").with_signature(
                SignatureDef::new([ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
                    .with_argument_options([named("x")]),
            ),
        ],
        ..Catalog::default()
    };
    assert!(matches!(
        module.analyze_statement_in("SELECT nd(1, 2)", &catalog),
        Err(Error::Protocol(_))
    ));
}

#[test]
fn default_of_the_wrong_type_is_rejected() {
    let mut module = Module::new().unwrap();
    let catalog = named_catalog(
        [ColumnType::Int64, ColumnType::Int64],
        [ArgumentCardinality::Required, ArgumentCardinality::Optional],
        [
            named("x"),
            ArgumentOptions {
                default: Some(DefaultValue::String("d".to_owned())),
                ..named("y")
            },
        ],
    );
    assert!(matches!(
        module.analyze_statement_in("SELECT nd(1)", &catalog),
        Err(Error::GoogleSql(_))
    ));
}

fn tvf_columns() -> Vec<ColumnDef> {
    vec![ColumnDef {
        name: "v".to_string(),
        ty: ColumnType::Int64,
    }]
}

fn tvf_catalog_with_t(tvf: TvfDef) -> Catalog {
    Catalog {
        tables: vec![TableDef {
            name: "t".to_string(),
            columns: vec![ColumnDef {
                name: "a".to_string(),
                ty: ColumnType::Int64,
            }],
        }],
        table_functions: vec![tvf],
        ..Catalog::default()
    }
}

/// The literal values under the first `ResolvedTVFScan` of `sql`, in tree order.
fn tvf_literals(module: &mut Module, sql: &str, catalog: &Catalog) -> Vec<LiteralValue> {
    fn find(node: &ResolvedNode) -> Option<&ResolvedNode> {
        if node.kind() == "ResolvedTVFScan" {
            return Some(node);
        }
        node.children().iter().find_map(find)
    }
    fn collect(node: &ResolvedNode, out: &mut Vec<LiteralValue>) {
        if let Some(literal) = node.literal_value() {
            out.push(literal.clone());
        }
        for child in node.children() {
            collect(child, out);
        }
    }
    let tree = module.resolved_tree_in(sql, catalog).unwrap().unwrap();
    let mut out = Vec::new();
    collect(find(&tree).unwrap(), &mut out);
    out
}

fn assert_resolves(module: &mut Module, sql: &str, catalog: &Catalog) {
    let result = module.analyze_statement_in(sql, catalog);
    assert!(result.is_ok(), "{sql} must resolve, got: {result:?}");
}

fn assert_rejected(module: &mut Module, sql: &str, catalog: &Catalog) {
    let result = module.analyze_statement_in(sql, catalog);
    assert!(
        matches!(result, Err(Error::GoogleSql(_))),
        "{sql} must be rejected, got: {result:?}"
    );
}

#[test]
fn tvf_optional_scalar_argument_may_be_omitted() {
    let mut module = Module::new().unwrap();
    let catalog = tvf_catalog_with_t(
        TvfDef::new("f", tvf_columns())
            .with_arguments([
                TvfArgument::Scalar(ColumnType::Int64),
                TvfArgument::Scalar(ColumnType::Int64),
            ])
            .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Optional]),
    );

    assert_resolves(&mut module, "SELECT * FROM f(1)", &catalog);
    assert_resolves(&mut module, "SELECT * FROM f(1, 2)", &catalog);
    assert_rejected(&mut module, "SELECT * FROM f(1, 2, 3)", &catalog);
    assert_rejected(&mut module, "SELECT * FROM f()", &catalog);
}

#[test]
fn tvf_repeated_scalar_argument_takes_any_number_of_values() {
    let mut module = Module::new().unwrap();
    let catalog = tvf_catalog_with_t(
        TvfDef::new("f", tvf_columns())
            .with_arguments([
                TvfArgument::Scalar(ColumnType::Int64),
                TvfArgument::Scalar(ColumnType::Int64),
            ])
            .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Repeated]),
    );

    assert_resolves(&mut module, "SELECT * FROM f(1)", &catalog);
    assert_resolves(&mut module, "SELECT * FROM f(1, 2, 3)", &catalog);
    assert_rejected(&mut module, "SELECT * FROM f()", &catalog);
}

#[test]
fn tvf_named_scalar_argument_with_default() {
    let mut module = Module::new().unwrap();
    let catalog = tvf_catalog_with_t(
        TvfDef::new("f", tvf_columns())
            .with_arguments([
                TvfArgument::Scalar(ColumnType::Int64),
                TvfArgument::Scalar(ColumnType::Int64),
            ])
            .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Optional])
            .with_argument_options([
                ArgumentOptions::default(),
                ArgumentOptions {
                    default: Some(DefaultValue::Int64(7)),
                    ..named("b")
                },
            ]),
    );

    assert_eq!(
        tvf_literals(&mut module, "SELECT * FROM f(1)", &catalog),
        [LiteralValue::Int64(1), LiteralValue::Int64(7)],
        "an omitted argument takes its default",
    );
    assert_eq!(
        tvf_literals(&mut module, "SELECT * FROM f(1, b => 2)", &catalog),
        [LiteralValue::Int64(1), LiteralValue::Int64(2)],
    );
    assert_rejected(&mut module, "SELECT * FROM f(b => 2)", &catalog);
}

#[test]
fn tvf_named_only_scalar_argument_rejects_a_positional_call() {
    let mut module = Module::new().unwrap();
    let catalog = tvf_catalog_with_t(
        TvfDef::new("f", tvf_columns())
            .with_arguments([
                TvfArgument::Scalar(ColumnType::Int64),
                TvfArgument::Scalar(ColumnType::Int64),
            ])
            .with_argument_options([
                ArgumentOptions::default(),
                ArgumentOptions {
                    named_kind: NamedArgumentKind::NamedOnly,
                    ..named("b")
                },
            ]),
    );

    assert_resolves(&mut module, "SELECT * FROM f(1, b => 2)", &catalog);
    assert_rejected(&mut module, "SELECT * FROM f(1, 2)", &catalog);
}

#[test]
fn tvf_optional_any_relation_argument_may_be_omitted() {
    let mut module = Module::new().unwrap();
    let catalog = tvf_catalog_with_t(
        TvfDef::new("f", tvf_columns())
            .with_arguments([TvfArgument::AnyRelation])
            .with_cardinalities([ArgumentCardinality::Optional]),
    );

    assert_resolves(&mut module, "SELECT * FROM f()", &catalog);
    assert_resolves(&mut module, "SELECT * FROM f(TABLE t)", &catalog);
    assert_resolves(&mut module, "SELECT * FROM f((SELECT 1 AS a))", &catalog);
    assert_rejected(&mut module, "SELECT * FROM f(TABLE t, TABLE t)", &catalog);
}

#[test]
fn tvf_named_any_relation_argument_resolves_by_name() {
    let mut module = Module::new().unwrap();
    let catalog = tvf_catalog_with_t(
        TvfDef::new("f", tvf_columns())
            .with_arguments([TvfArgument::AnyRelation])
            .with_cardinalities([ArgumentCardinality::Optional])
            .with_argument_options([named("input")]),
    );

    assert_resolves(
        &mut module,
        "SELECT * FROM f(input => (SELECT 1 AS a))",
        &catalog,
    );
    assert_rejected(
        &mut module,
        "SELECT * FROM f(other => (SELECT 1 AS a))",
        &catalog,
    );
}

#[test]
fn tvf_rejects_unsupported_relation_argument_shapes_without_poisoning_the_module() {
    let mut module = Module::new().unwrap();
    let schema = vec![ColumnDef {
        name: "a".to_string(),
        ty: ColumnType::Int64,
    }];
    // Each of these would abort the guest, so they must fail up front in Rust.
    let unsupported = [
        TvfDef::new("f", tvf_columns())
            .with_arguments([TvfArgument::AnyRelation])
            .with_cardinalities([ArgumentCardinality::Repeated]),
        TvfDef::new("f", tvf_columns())
            .with_arguments([TvfArgument::Relation(schema.clone())])
            .with_cardinalities([ArgumentCardinality::Repeated]),
        TvfDef::new("f", tvf_columns())
            .with_arguments([TvfArgument::Relation(schema)])
            .with_cardinalities([ArgumentCardinality::Optional]),
        TvfDef::new("f", tvf_columns())
            .with_arguments([TvfArgument::AnyRelation])
            .with_cardinalities([ArgumentCardinality::Optional])
            .with_argument_options([ArgumentOptions {
                default: Some(DefaultValue::Int64(1)),
                ..ArgumentOptions::default()
            }]),
    ];
    for tvf in unsupported {
        let catalog = tvf_catalog_with_t(tvf);
        let result = module.analyze_statement_in("SELECT * FROM f(TABLE t)", &catalog);
        assert!(
            matches!(result, Err(Error::Protocol(_))),
            "expected a Protocol error, got: {result:?}"
        );
    }
    // The module is still usable: the rejection happened before any guest call.
    assert!(module.analyze_statement("SELECT 1").is_ok());
}

#[test]
fn tvf_rejects_inconsistent_argument_metadata() {
    let mut module = Module::new().unwrap();
    let scalar =
        || TvfDef::new("f", tvf_columns()).with_arguments([TvfArgument::Scalar(ColumnType::Int64)]);
    let invalid = [
        scalar().with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Optional]),
        scalar().with_argument_options([ArgumentOptions::default(), ArgumentOptions::default()]),
        // A default needs an optional argument.
        scalar().with_argument_options([ArgumentOptions {
            default: Some(DefaultValue::Int64(1)),
            ..named("b")
        }]),
        // A non-default kind needs a name.
        scalar().with_argument_options([ArgumentOptions {
            named_kind: NamedArgumentKind::NamedOnly,
            ..ArgumentOptions::default()
        }]),
    ];
    for tvf in invalid {
        let catalog = tvf_catalog_with_t(tvf);
        let result = module.analyze_statement_in("SELECT * FROM f(1)", &catalog);
        assert!(
            matches!(result, Err(Error::Protocol(_))),
            "expected a Protocol error, got: {result:?}"
        );
    }
}

fn procedure_catalog(signature: SignatureDef) -> Catalog {
    Catalog {
        procedures: vec![ProcedureDef::new("p").with_signature(signature)],
        ..Catalog::default()
    }
}

#[test]
fn procedure_optional_argument_may_be_omitted() {
    let mut module = Module::new().unwrap();
    let catalog = procedure_catalog(
        SignatureDef::new([ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
            .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Optional]),
    );

    assert_resolves(&mut module, "CALL p(1)", &catalog);
    assert_resolves(&mut module, "CALL p(1, 2)", &catalog);
    assert_rejected(&mut module, "CALL p(1, 2, 3)", &catalog);
    assert_rejected(&mut module, "CALL p()", &catalog);
}

#[test]
fn procedure_repeated_argument_takes_any_number_of_values() {
    let mut module = Module::new().unwrap();
    let catalog = procedure_catalog(
        SignatureDef::new([ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
            .with_cardinalities([ArgumentCardinality::Required, ArgumentCardinality::Repeated]),
    );

    assert_resolves(&mut module, "CALL p(1)", &catalog);
    assert_resolves(&mut module, "CALL p(1, 2, 3)", &catalog);
    assert_rejected(&mut module, "CALL p()", &catalog);
}

#[test]
fn procedure_template_argument_binds_per_call() {
    let mut module = Module::new().unwrap();
    let catalog = procedure_catalog(SignatureDef::new(
        [ArgumentType::ArrayAny(1)],
        ColumnType::Int64,
    ));

    assert_resolves(&mut module, "CALL p([1, 2])", &catalog);
    assert_rejected(&mut module, "CALL p(1)", &catalog);
}

#[test]
fn procedure_ignores_the_signature_return_type() {
    let mut module = Module::new().unwrap();
    let catalog = procedure_catalog(SignatureDef::new([ColumnType::Int64], ColumnType::String));

    assert_resolves(&mut module, "CALL p(1)", &catalog);
}

#[test]
fn procedure_rejects_what_call_would_silently_ignore() {
    let mut module = Module::new().unwrap();
    let invalid = [
        SignatureDef::new([ColumnType::Int64], ColumnType::Int64)
            .with_argument_options([named("x")]),
        SignatureDef::new([ColumnType::Int64], ColumnType::Int64)
            .with_cardinalities([ArgumentCardinality::Optional])
            .with_argument_options([ArgumentOptions {
                default: Some(DefaultValue::Int64(1)),
                ..ArgumentOptions::default()
            }]),
        SignatureDef::new([ColumnType::Int64], ColumnType::Int64)
            .with_options(FunctionSignatureOptions::new().with_is_hidden(true)),
    ];
    for signature in invalid {
        let result = module.analyze_statement_in("CALL p(1)", &procedure_catalog(signature));
        assert!(
            matches!(result, Err(Error::Protocol(_))),
            "expected a Protocol error, got: {result:?}"
        );
    }
}

#[test]
fn procedure_without_a_signature_takes_no_arguments() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        procedures: vec![ProcedureDef::new("p")],
        ..Catalog::default()
    };

    assert_resolves(&mut module, "CALL p()", &catalog);
    assert_rejected(&mut module, "CALL p(1)", &catalog);
}

/// A catalog holding `f(INT64)` of `kind` with `options`, and a table `t(n INT64)`.
fn window_catalog(kind: FunctionKind, options: FunctionOptions) -> Catalog {
    Catalog {
        tables: vec![TableDef {
            name: "t".into(),
            columns: vec![ColumnDef {
                name: "n".into(),
                ty: ColumnType::Int64,
            }],
        }],
        functions: vec![
            FunctionDef::scalar("f", [ColumnType::Int64], ColumnType::Int64)
                .with_kind(kind)
                .with_options(options),
        ],
        ..Catalog::default()
    }
}

fn analysis_error(module: &mut Module, sql: &str, catalog: &Catalog) -> Option<String> {
    module
        .analyze_statement_in(sql, catalog)
        .err()
        .map(|e| e.to_string())
}

#[test]
fn window_ordering_support_controls_over_order_by() {
    const EMPTY: &str = "SELECT f(n) OVER () FROM t";
    const ORDERED: &str = "SELECT f(n) OVER (ORDER BY n) FROM t";
    // (support, expected error for EMPTY, expected error for ORDERED)
    let cases = [
        (
            WindowOrderSupport::Unsupported,
            None,
            Some("Window ORDER BY is not allowed"),
        ),
        (WindowOrderSupport::Optional, None, None),
        (
            WindowOrderSupport::Required,
            Some("Window ORDER BY is required"),
            None,
        ),
    ];
    let mut module = Module::new().unwrap();
    for kind in [FunctionKind::Analytic, FunctionKind::Aggregate] {
        for (support, empty_error, ordered_error) in cases {
            let options = FunctionOptions::new()
                .with_supports_over_clause(true)
                .with_window_ordering_support(support);
            let catalog = window_catalog(kind, options);
            for (sql, expected) in [(EMPTY, empty_error), (ORDERED, ordered_error)] {
                let err = analysis_error(&mut module, sql, &catalog);
                match expected {
                    None => assert!(err.is_none(), "{kind:?} {support:?} `{sql}`: {err:?}"),
                    Some(message) => assert!(
                        err.as_deref().is_some_and(|e| e.contains(message)),
                        "{kind:?} {support:?} `{sql}`: {err:?}"
                    ),
                }
            }
        }
    }
}

#[test]
fn window_ordering_support_keeps_the_other_options_and_signatures() {
    let mut module = Module::new().unwrap();
    let options = FunctionOptions::new()
        .with_window_ordering_support(WindowOrderSupport::Required)
        .with_supports_window_framing(true)
        .with_sql_name("G");
    let mut catalog = window_catalog(FunctionKind::Analytic, options.clone());
    // A second overload and an optional argument both survive the carrier.
    catalog.functions = vec![
        FunctionDef::new("f")
            .with_kind(FunctionKind::Analytic)
            .with_options(options)
            .with_signature(
                SignatureDef::new([ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Required,
                        ArgumentCardinality::Optional,
                    ]),
            )
            .with_signature(SignatureDef::new([ColumnType::String], ColumnType::String)),
    ];
    catalog.tables[0].columns.push(ColumnDef {
        name: "s".into(),
        ty: ColumnType::String,
    });
    for sql in [
        "SELECT f(n) OVER (ORDER BY n) FROM t",
        "SELECT f(n, 1) OVER (ORDER BY n) FROM t",
        "SELECT f(s) OVER (ORDER BY n) FROM t",
        "SELECT f(n) OVER (ORDER BY n ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t",
    ] {
        assert!(
            analysis_error(&mut module, sql, &catalog).is_none(),
            "{sql}"
        );
    }
    // `sql_name` names the function in the signature-mismatch error.
    let err = analysis_error(
        &mut module,
        "SELECT f(TRUE) OVER (ORDER BY n) FROM t",
        &catalog,
    )
    .unwrap();
    assert!(err.contains("function G"), "sql_name is kept: {err}");
    // Repeated registration of the carrier-built function stays healthy.
    for _ in 0..20 {
        assert!(
            analysis_error(
                &mut module,
                "SELECT f(n) OVER (ORDER BY n) FROM t",
                &catalog
            )
            .is_none()
        );
    }
}

#[test]
fn window_ordering_support_rejects_unrepresentable_options() {
    let mut module = Module::new().unwrap();
    let optional = || {
        FunctionOptions::new()
            .with_supports_over_clause(true)
            .with_window_ordering_support(WindowOrderSupport::Optional)
    };
    let cases = [
        (
            "no OVER",
            FunctionKind::Aggregate,
            FunctionOptions::new().with_window_ordering_support(WindowOrderSupport::Optional),
        ),
        (
            "no distinct",
            FunctionKind::Analytic,
            optional().with_supports_distinct_modifier(false),
        ),
        (
            "no where",
            FunctionKind::Analytic,
            optional().with_supports_where_modifier(false),
        ),
        (
            "no group by",
            FunctionKind::Analytic,
            optional().with_supports_group_by_modifier(false),
        ),
        (
            "hidden signatures",
            FunctionKind::Analytic,
            optional().with_hide_supported_signatures(true),
        ),
    ];
    for (label, kind, options) in cases {
        let catalog = window_catalog(kind, options);
        let result = module.analyze_statement_in("SELECT 1", &catalog);
        assert!(
            matches!(result, Err(Error::Protocol(_))),
            "{label}: {result:?}"
        );
    }
    // The module is still usable.
    assert!(
        module
            .analyze_statement_in("SELECT 1", &Catalog::default())
            .is_ok()
    );
}

/// A required `Relation(schema)` TVF argument can be named; optional and repeated are
/// rejected with the cause.
#[test]
fn named_relation_schema_tvf_argument() {
    common::assert_named_relation_schema_tvf(Module::new);
}
