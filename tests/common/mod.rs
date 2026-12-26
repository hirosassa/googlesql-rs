//! Shared by the native-engine integration tests (`tests/native.rs`,
//! `tests/native_ffi.rs`): the deeply-nested-SQL stack-safety check, the catalog
//! collision/option checks, and the `*_match_wasmtime` differentials that compare
//! the engine under test (made by the `new` constructor each helper takes)
//! against the default wasmtime engine.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed setup step should surface as a panic"
)]

use googlesql::{
    ArgumentType, Catalog, ColumnDef, ColumnType, ConstantDef, ConstantValue, EnumDef, EnumValue,
    Error, ErrorMessageMode, FunctionDef, FunctionKind, FunctionOptions, FunctionSignatureOptions,
    GraphEdgeTableDef, GraphLabelDef, GraphNodeReferenceDef, GraphNodeTableDef, GraphPropertyDef,
    LanguageFeature, LanguageVersion, Module, NameResolutionMode, NamedCatalog, NamedType,
    ProcedureDef, PropertyGraphDef, SignatureDef, TableDef, TvfDef,
};

/// Stack of the analysis thread, in KiB: 512 MiB unless `GOOGLESQL_TEST_STACK_KB`
/// overrides it.
///
/// The call-depth limit (`CALL_DEPTH_LIMIT` in `scripts/native-guest.lock`) is sized
/// for the *optimized* guest, whose deepest allowed recursion fits an 8 MiB thread.
/// CI exercises an unoptimized guest (about 100x bigger frames, ~100 MB at the
/// limit), so the default is generous: the test still tells the limit apart from an
/// overflow because [`PAST_THE_LIMIT`] is beyond the limit but far below what would
/// overflow even 512 MiB. To check the 8 MiB claim against an optimized build, run
/// with `GOOGLESQL_TEST_STACK_KB=8192`.
fn analysis_stack_bytes() -> usize {
    std::env::var("GOOGLESQL_TEST_STACK_KB")
        .ok()
        .and_then(|kb| kb.parse::<usize>().ok())
        .map_or(512 << 20, |kb| kb << 10)
}

/// Beyond what the call-depth limit admits (about 160 nested subqueries or 450
/// chained terms at a limit of 1800) but nowhere near a guest that has no limit
/// failing on its own, so only the limit can make these an error.
pub const PAST_THE_LIMIT: usize = 2_000;

/// Comfortably below the limit, so it must keep analyzing fine.
pub const WITHIN_THE_LIMIT: usize = 100;

pub fn nested_subqueries(depth: usize) -> String {
    format!("SELECT {}1{}", "(SELECT ".repeat(depth), ")".repeat(depth))
}

pub fn chained_terms(terms: usize) -> String {
    format!("SELECT 1{}", "+1".repeat(terms))
}

/// Analyzes `sql` on a fresh `Module` made by `new`, on a thread with a known
/// stack, so the result does not depend on the stack the test harness happens to
/// give the test.
#[expect(
    clippy::unwrap_in_result,
    reason = "test helper: a failed spawn/join/setup is a test failure, while the returned Result is the engine outcome under test"
)]
fn analyze_on_sized_stack(new: fn() -> Result<Module, Error>, sql: String) -> Result<usize, Error> {
    std::thread::Builder::new()
        .stack_size(analysis_stack_bytes())
        .spawn(move || {
            let mut module = new().expect("construct the module");
            module
                .analyze_output_columns(&sql, &[])
                .map(|columns| columns.len())
        })
        .expect("spawn the analysis thread")
        .join()
        .expect("analysis thread must not panic")
}

/// Asserts the depth-limit behavior of an engine built from the current guest:
/// too-deep SQL is an `Error::Wasm` (no abort, no panic), and SQL within the limit
/// still analyzes.
pub fn assert_deep_sql_is_an_error(new: fn() -> Result<Module, Error>) {
    for sql in [
        nested_subqueries(PAST_THE_LIMIT),
        chained_terms(PAST_THE_LIMIT),
    ] {
        let result = analyze_on_sized_stack(new, sql.clone());
        assert!(
            matches!(result, Err(Error::Wasm(_))),
            "too-deep SQL must be a guest-trap Error::Wasm, got {result:?} for {}…",
            sql.chars().take(40).collect::<String>(),
        );
    }
    for sql in [
        nested_subqueries(WITHIN_THE_LIMIT),
        chained_terms(WITHIN_THE_LIMIT),
    ] {
        let result = analyze_on_sized_stack(new, sql);
        assert_eq!(result.ok(), Some(1), "SQL within the limit must analyze");
    }
}

fn function_catalog(names: &[&str]) -> Catalog {
    Catalog {
        functions: names
            .iter()
            .map(|name| FunctionDef::scalar(*name, [ColumnType::Int64], ColumnType::Int64))
            .collect(),
        ..Catalog::default()
    }
}

/// Asserts that catalog function names which would abort the guest (a builtin
/// name, or a name registered twice, both compared case-insensitively) come back
/// as an ordinary `Error::Protocol` naming the culprit, and that the same
/// `Module` stays usable afterwards: a poisoned instance would fail every later
/// call with `Error::Wasm`.
pub fn assert_colliding_function_names_are_errors(new: fn() -> Result<Module, Error>) {
    let mut module = new().expect("construct the module");

    let collisions: [(&[&str], &str); 8] = [
        (&["first"], "first"),
        (&["FIRST"], "FIRST"),
        (&["abs"], "abs"),
        (&["if"], "if"),
        // Internal builtins are reserved too, even though SQL cannot spell them.
        (&["$add"], "$add"),
        // Registered by the guest but hidden from name lookup.
        (&["array_distinct"], "array_distinct"),
        (&["ident", "ident"], "ident"),
        (&["ident", "IDENT"], "IDENT"),
    ];
    for (names, culprit) in collisions {
        let result = module.analyze_statement_in("SELECT 1", &function_catalog(names));
        assert!(
            matches!(&result, Err(Error::Protocol(message)) if message.contains(culprit)),
            "{names:?} must be rejected with an Error::Protocol naming `{culprit}`, got {result:?}"
        );
        assert!(
            module.analyze_statement("SELECT 1").is_ok(),
            "the module must survive {names:?}"
        );
    }

    // Names near a builtin (or a distinct pair) still register and resolve.
    module
        .analyze_statement_in(
            "SELECT first_(1), abs_(1)",
            &function_catalog(&["first_", "abs_"]),
        )
        .expect("non-colliding names register");

    // A sub-catalog receives no builtins, so a builtin name is fine there, but a
    // duplicate within it is still rejected.
    let nested = |names: &[&str]| Catalog {
        catalogs: vec![NamedCatalog {
            name: "ds".into(),
            catalog: function_catalog(names),
        }],
        ..Catalog::default()
    };
    module
        .analyze_statement_in("SELECT ds.first(1)", &nested(&["first"]))
        .expect("a builtin name is allowed inside a sub-catalog");
    assert!(
        matches!(
            module.analyze_statement_in("SELECT 1", &nested(&["f", "f"])),
            Err(Error::Protocol(_))
        ),
        "a duplicate inside a sub-catalog must be rejected"
    );
    module
        .analyze_statement("SELECT 1")
        .expect("the module must survive the sub-catalog duplicate");
}

fn column(name: &str) -> ColumnDef {
    ColumnDef {
        name: name.into(),
        ty: ColumnType::Int64,
    }
}

fn table(name: &str) -> TableDef {
    TableDef {
        name: name.into(),
        columns: vec![column("a")],
    }
}

fn constant(name: &str) -> ConstantDef {
    ConstantDef {
        name: name.into(),
        value: ConstantValue::Int64(1),
    }
}

fn tvf(name: &str) -> TvfDef {
    TvfDef::new(name, [column("a")])
}

fn procedure(name: &str) -> ProcedureDef {
    ProcedureDef::new(name)
}

fn named_type(name: &str) -> NamedType {
    NamedType {
        name: name.into(),
        ty: ColumnType::Int64,
    }
}

fn enum_def(name: &str) -> EnumDef {
    EnumDef {
        name: name.into(),
        values: vec![EnumValue {
            name: "A".into(),
            number: 0,
        }],
    }
}

fn label(name: &str) -> GraphLabelDef {
    GraphLabelDef {
        name: name.into(),
        properties: vec![GraphPropertyDef {
            name: "p".into(),
            ty: ColumnType::Int64,
            value_sql: "id".into(),
        }],
    }
}

fn node_table(name: &str, label_name: &str) -> GraphNodeTableDef {
    GraphNodeTableDef {
        name: name.into(),
        columns: vec![column("id")],
        key_columns: vec![0],
        labels: vec![label(label_name)],
    }
}

fn edge_table(name: &str, label_name: &str, node: &str) -> GraphEdgeTableDef {
    let reference = || GraphNodeReferenceDef {
        node_table: node.into(),
        edge_columns: vec![0],
        node_columns: vec![0],
    };
    GraphEdgeTableDef {
        name: name.into(),
        columns: vec![column("id")],
        key_columns: vec![0],
        labels: vec![label(label_name)],
        source: reference(),
        destination: reference(),
    }
}

fn graph(name: &str) -> PropertyGraphDef {
    PropertyGraphDef {
        name: name.into(),
        node_tables: vec![node_table("n", "l")],
        edge_tables: vec![],
    }
}

fn sub_catalog(name: &str, catalog: Catalog) -> NamedCatalog {
    NamedCatalog {
        name: name.into(),
        catalog,
    }
}

fn graph_catalog(nodes: Vec<GraphNodeTableDef>, edges: Vec<GraphEdgeTableDef>) -> Catalog {
    Catalog {
        property_graphs: vec![PropertyGraphDef {
            name: "g".into(),
            node_tables: nodes,
            edge_tables: edges,
        }],
        ..Catalog::default()
    }
}

type Collision = (&'static str, Catalog, &'static str);

/// One name registered twice in each namespace of a catalog.
fn same_namespace_collisions() -> Vec<Collision> {
    vec![
        (
            "table",
            Catalog {
                tables: vec![table("t"), table("t")],
                ..Catalog::default()
            },
            "table `t`",
        ),
        (
            "table, other case",
            Catalog {
                tables: vec![table("t"), table("T")],
                ..Catalog::default()
            },
            "table `T`",
        ),
        (
            "constant",
            Catalog {
                constants: vec![constant("k"), constant("K")],
                ..Catalog::default()
            },
            "constant `K`",
        ),
        (
            "table function",
            Catalog {
                table_functions: vec![tvf("f"), tvf("F")],
                ..Catalog::default()
            },
            "table function `F`",
        ),
        (
            "procedure",
            Catalog {
                procedures: vec![procedure("p"), procedure("P")],
                ..Catalog::default()
            },
            "procedure `P`",
        ),
        (
            "connection",
            Catalog {
                connections: vec!["c".into(), "C".into()],
                ..Catalog::default()
            },
            "connection `C`",
        ),
        (
            "named type",
            Catalog {
                types: vec![named_type("t"), named_type("T")],
                ..Catalog::default()
            },
            "named type `T`",
        ),
        (
            "enum",
            Catalog {
                enums: vec![enum_def("e"), enum_def("E")],
                ..Catalog::default()
            },
            "enum `E`",
        ),
        (
            "property graph",
            Catalog {
                property_graphs: vec![graph("g"), graph("G")],
                ..Catalog::default()
            },
            "property graph `G`",
        ),
        (
            "sub-catalog",
            Catalog {
                catalogs: vec![
                    sub_catalog("s", Catalog::default()),
                    sub_catalog("S", Catalog::default()),
                ],
                ..Catalog::default()
            },
            "sub-catalog `S`",
        ),
    ]
}

/// Namespaces the guest shares between two kinds, and graph labels.
fn shared_namespace_collisions() -> Vec<Collision> {
    vec![
        // Namespaces the guest shares between two kinds.
        (
            "table vs property graph",
            Catalog {
                tables: vec![table("t")],
                property_graphs: vec![graph("T")],
                ..Catalog::default()
            },
            "property graph `T`",
        ),
        (
            "named type vs enum",
            Catalog {
                types: vec![named_type("t")],
                enums: vec![enum_def("T")],
                ..Catalog::default()
            },
            "enum `T`",
        ),
        // Graph labels share one namespace across the graph's node and edge tables.
        (
            "graph label within a node table",
            graph_catalog(
                vec![GraphNodeTableDef {
                    labels: vec![label("l"), label("L")],
                    ..node_table("n", "l")
                }],
                vec![],
            ),
            "graph label `L`",
        ),
        (
            "graph label across node tables",
            graph_catalog(vec![node_table("n1", "l"), node_table("n2", "L")], vec![]),
            "graph label `L`",
        ),
        (
            "graph label across a node and an edge table",
            graph_catalog(vec![node_table("n", "l")], vec![edge_table("e", "L", "n")]),
            "graph label `L`",
        ),
    ]
}

/// The same checks apply inside a sub-catalog.
fn nested_collisions() -> Vec<Collision> {
    let nested = |inner: Catalog| Catalog {
        catalogs: vec![sub_catalog("ds", inner)],
        ..Catalog::default()
    };

    vec![
        // The same checks apply inside a sub-catalog.
        (
            "table in a sub-catalog",
            nested(Catalog {
                tables: vec![table("t"), table("T")],
                ..Catalog::default()
            }),
            "table `T`",
        ),
        (
            "sub-catalog in a sub-catalog",
            nested(Catalog {
                catalogs: vec![
                    sub_catalog("s", Catalog::default()),
                    sub_catalog("S", Catalog::default()),
                ],
                ..Catalog::default()
            }),
            "sub-catalog `S`",
        ),
    ]
}

/// Asserts that catalog entries which would abort the guest (the same name
/// registered twice within one namespace of one catalog, compared
/// case-insensitively) come back as an ordinary `Error::Protocol` naming the
/// kind and the culprit, that the same `Module` stays usable afterwards, and that
/// look-alikes which the guest accepts (a name reused across namespaces, in
/// different sub-catalogs, or merely close) still register.
pub fn assert_colliding_catalog_names_are_errors(new: fn() -> Result<Module, Error>) {
    let mut module = new().expect("construct the module");

    let collisions = [
        same_namespace_collisions(),
        shared_namespace_collisions(),
        nested_collisions(),
    ]
    .concat();
    for (what, catalog, culprit) in collisions {
        let result = module.analyze_statement_in("SELECT 1", &catalog);
        assert!(
            matches!(&result, Err(Error::Protocol(message)) if message.contains(culprit)),
            "{what} must be rejected with an Error::Protocol containing `{culprit}`, got {result:?}"
        );
        assert!(
            module
                .analyze_statement_in(
                    "SELECT a FROM t",
                    &Catalog {
                        tables: vec![table("t")],
                        ..Catalog::default()
                    }
                )
                .is_ok(),
            "the module must survive {what}"
        );
    }

    // One name in every namespace the guest keeps apart is fine, as is a builtin
    // name (unlike functions, none of these share the builtins' namespace).
    let spread = Catalog {
        tables: vec![table("x"), table("count")],
        constants: vec![constant("x"), constant("first")],
        table_functions: vec![tvf("x"), tvf("abs")],
        procedures: vec![procedure("x")],
        connections: vec!["x".into()],
        types: vec![named_type("x")],
        functions: vec![FunctionDef::scalar(
            "x",
            [ColumnType::Int64],
            ColumnType::Int64,
        )],
        catalogs: vec![sub_catalog("x", Catalog::default())],
        ..Catalog::default()
    };
    module
        .analyze_statement_in("SELECT 1", &spread)
        .expect("one name across separate namespaces registers");
    let graph_and_enum = Catalog {
        property_graphs: vec![graph("x")],
        enums: vec![enum_def("x")],
        ..Catalog::default()
    };
    module
        .analyze_statement_in("SELECT 1", &graph_and_enum)
        .expect("a graph and an enum named alike register");

    // Near-misses, and the same name in different (sub-)catalogs, still register.
    let near = Catalog {
        tables: vec![table("t"), table("t_"), table("t1")],
        catalogs: vec![
            sub_catalog(
                "a",
                Catalog {
                    tables: vec![table("t")],
                    ..Catalog::default()
                },
            ),
            sub_catalog(
                "b",
                Catalog {
                    tables: vec![table("t")],
                    ..Catalog::default()
                },
            ),
        ],
        ..Catalog::default()
    };
    module
        .analyze_statement_in("SELECT 1 FROM a.t AS x, b.t AS y, t AS z", &near)
        .expect("near-miss and per-sub-catalog names register");
    // Graph element tables and properties are not label-namespaced: only labels are.
    module
        .analyze_statement_in(
            "SELECT 1",
            &graph_catalog(
                vec![node_table("n", "l1"), node_table("N", "l2")],
                vec![edge_table("n", "l3", "n")],
            ),
        )
        .expect("element tables and properties may repeat");
    // The guest compares ASCII case only.
    module
        .analyze_statement_in(
            "SELECT 1",
            &Catalog {
                tables: vec![table("\u{e9}"), table("\u{c9}")],
                ..Catalog::default()
            },
        )
        .expect("non-ASCII case variants are distinct names");
}

fn options_catalog(function: FunctionDef) -> Catalog {
    Catalog {
        tables: vec![TableDef {
            name: "t".to_owned(),
            columns: vec![
                ColumnDef {
                    name: "n".to_owned(),
                    ty: ColumnType::Int64,
                },
                ColumnDef {
                    name: "s".to_owned(),
                    ty: ColumnType::String,
                },
            ],
        }],
        functions: vec![function],
        ..Catalog::default()
    }
}

fn int_function(kind: FunctionKind, options: FunctionOptions) -> FunctionDef {
    FunctionDef::scalar("f", [ColumnType::Int64], ColumnType::Int64)
        .with_kind(kind)
        .with_options(options)
}

/// The analyzer's verdict on one call: accepted, or rejected with an error
/// message containing the given text.
enum Verdict {
    Accepts,
    Rejects(&'static str),
}

/// Asserts that `FunctionKind::Analytic` and each exposed `FunctionOptions` flag
/// change what the analyzer accepts, with the same verdicts on every backend, and
/// that an option the guest cannot take (an `OVER` clause on a scalar function,
/// which aborts it) is an ordinary `Error::Protocol` that leaves the `Module`
/// usable.
pub fn assert_function_options_change_analysis(new: fn() -> Result<Module, Error>) {
    let mut module = new().expect("construct the module");
    assert_option_cases(&mut module);
    assert_error_text_options(&mut module);
    assert_scalar_over_is_rejected(&mut module);
}

/// One `(label, function, sql, verdict)` row per flag state under test.
type OptionCase = (&'static str, FunctionDef, &'static str, Verdict);

#[expect(clippy::too_many_lines, reason = "a flat table of cases")]
fn option_cases() -> Vec<OptionCase> {
    use FunctionKind::{Aggregate, Analytic, Scalar};
    use Verdict::{Accepts, Rejects};

    const OVER: &str = "SELECT f(n) OVER () FROM t";
    const FRAME: &str = "SELECT f(n) OVER (ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t";
    let plain = "SELECT f(n) FROM t";
    let default = FunctionOptions::new;

    vec![
        (
            "analytic with OVER",
            int_function(Analytic, default()),
            OVER,
            Accepts,
        ),
        (
            "analytic with PARTITION BY",
            int_function(Analytic, default()),
            "SELECT f(n) OVER (PARTITION BY s) FROM t",
            Accepts,
        ),
        (
            "analytic without OVER",
            int_function(Analytic, default()),
            plain,
            Rejects("cannot be called without an OVER clause"),
        ),
        (
            "analytic stays OVER-capable when the flag is cleared",
            int_function(Analytic, default().with_supports_over_clause(false)),
            OVER,
            Accepts,
        ),
        (
            "scalar with OVER",
            int_function(Scalar, default()),
            OVER,
            Rejects("does not support an OVER clause"),
        ),
        (
            "aggregate with OVER by default",
            int_function(Aggregate, default()),
            OVER,
            Rejects("does not support an OVER clause"),
        ),
        (
            "aggregate with OVER enabled",
            int_function(Aggregate, default().with_supports_over_clause(true)),
            OVER,
            Accepts,
        ),
        (
            "window frame by default",
            int_function(Analytic, default()),
            FRAME,
            Rejects("Window framing clause is not allowed"),
        ),
        (
            "window frame enabled",
            int_function(Analytic, default().with_supports_window_framing(true)),
            FRAME,
            Accepts,
        ),
        (
            "DISTINCT by default",
            int_function(Aggregate, default()),
            "SELECT f(DISTINCT n) FROM t",
            Accepts,
        ),
        (
            "DISTINCT disabled",
            int_function(Aggregate, default().with_supports_distinct_modifier(false)),
            "SELECT f(DISTINCT n) FROM t",
            Rejects("does not support DISTINCT"),
        ),
        (
            "IGNORE NULLS by default",
            int_function(Aggregate, default()),
            "SELECT f(n IGNORE NULLS) FROM t",
            Rejects("IGNORE NULLS and RESPECT NULLS are not allowed"),
        ),
        (
            "IGNORE NULLS enabled",
            int_function(
                Aggregate,
                default().with_supports_null_handling_modifier(true),
            ),
            "SELECT f(n IGNORE NULLS) FROM t",
            Accepts,
        ),
        (
            "LIMIT by default",
            int_function(Aggregate, default()),
            "SELECT f(n LIMIT 1) FROM t",
            Rejects("does not support LIMIT"),
        ),
        (
            "LIMIT enabled",
            int_function(Aggregate, default().with_supports_limit(true)),
            "SELECT f(n LIMIT 1) FROM t",
            Accepts,
        ),
        (
            "ORDER BY by default",
            int_function(Aggregate, default()),
            "SELECT f(n ORDER BY n) FROM t",
            Rejects("does not support ORDER BY"),
        ),
        (
            "ORDER BY enabled",
            int_function(Aggregate, default().with_supports_order_by(true)),
            "SELECT f(n ORDER BY n) FROM t",
            Accepts,
        ),
        (
            "HAVING MAX by default",
            int_function(Aggregate, default()),
            "SELECT f(n HAVING MAX n) FROM t",
            Accepts,
        ),
        (
            "HAVING MAX disabled",
            int_function(Aggregate, default().with_supports_having_modifier(false)),
            "SELECT f(n HAVING MAX n) FROM t",
            Rejects("does not support HAVING"),
        ),
        (
            "WHERE modifier by default",
            int_function(Aggregate, default()),
            "SELECT f(n WHERE n > 1) FROM t",
            Accepts,
        ),
        (
            "WHERE modifier disabled",
            int_function(Aggregate, default().with_supports_where_modifier(false)),
            "SELECT f(n WHERE n > 1) FROM t",
            Rejects("does not support WHERE modifier"),
        ),
        (
            "GROUP BY modifier by default",
            int_function(Aggregate, default()),
            "SELECT f(MAX(n) GROUP BY s) FROM t",
            Accepts,
        ),
        (
            "GROUP BY modifier disabled",
            int_function(Aggregate, default().with_supports_group_by_modifier(false)),
            "SELECT f(MAX(n) GROUP BY s) FROM t",
            Rejects("does not support GROUP BY modifiers"),
        ),
        (
            "SAFE call by default",
            int_function(Scalar, default()),
            "SELECT SAFE.f(n) FROM t",
            Accepts,
        ),
        (
            "SAFE call disabled",
            int_function(Scalar, default().with_supports_safe_error_mode(false)),
            "SELECT SAFE.f(n) FROM t",
            Rejects("does not support SAFE error mode"),
        ),
    ]
}

fn assert_option_cases(module: &mut Module) {
    use Verdict::{Accepts, Rejects};

    for (label, function, sql, verdict) in option_cases() {
        let result = module.analyze_output_columns_in(sql, &options_catalog(function));
        match verdict {
            Accepts => {
                let columns = result
                    .map_err(|error| format!("{label}: {error}"))
                    .expect("the call must analyze");
                assert_eq!(columns.len(), 1, "{label}: one output column");
            }
            Rejects(text) => {
                let error = result.expect_err(label);
                assert!(
                    matches!(error, Error::GoogleSql(_)) && error.to_string().contains(text),
                    "{label}: expected a GoogleSQL error containing `{text}`, got {error}"
                );
            }
        }
    }
}

/// The options that only reshape an error message.
fn assert_error_text_options(module: &mut Module) {
    use FunctionKind::Scalar;

    let default = FunctionOptions::new;
    // A "no matching signature" error lists the signatures unless hidden.
    let wrong_type = "SELECT f(s) FROM t";
    let listed = module
        .analyze_output_columns_in(
            wrong_type,
            &options_catalog(int_function(Scalar, default())),
        )
        .expect_err("a STRING argument does not match f(INT64)")
        .to_string();
    assert!(listed.contains("Signature: F(INT64)"), "got {listed}");
    let hidden = module
        .analyze_output_columns_in(
            wrong_type,
            &options_catalog(int_function(
                Scalar,
                default().with_hide_supported_signatures(true),
            )),
        )
        .expect_err("a STRING argument does not match f(INT64)")
        .to_string();
    assert!(hidden.contains("No matching signature"), "got {hidden}");
    assert!(!hidden.contains("Signature: F(INT64)"), "got {hidden}");

    // The sql name replaces the registered name in error messages.
    let renamed = module
        .analyze_output_columns_in(
            wrong_type,
            &options_catalog(int_function(Scalar, default().with_sql_name("my_f"))),
        )
        .expect_err("a STRING argument does not match f(INT64)")
        .to_string();
    assert!(renamed.contains("MY_F"), "got {renamed}");
    assert!(!renamed.contains("UDF:F"), "got {renamed}");
}

/// OVER on a scalar function would abort the guest; it is rejected up front.
fn assert_scalar_over_is_rejected(module: &mut Module) {
    use FunctionKind::Scalar;

    let default = FunctionOptions::new;
    let scalar_over = int_function(Scalar, default().with_supports_over_clause(true));
    let result = module.analyze_statement_in("SELECT 1", &options_catalog(scalar_over));
    assert!(
        matches!(&result, Err(Error::Protocol(message)) if message.contains("`f`")),
        "a scalar function with OVER must be an Error::Protocol naming it, got {result:?}"
    );
    assert!(
        module.analyze_statement("SELECT 1").is_ok(),
        "the module must survive a scalar function registered with OVER"
    );
}

/// Two-overload `f`: `f(INT64) -> INT64` (carrying `options`) and
/// `f(STRING) -> STRING`.
fn overloaded_function(options: FunctionSignatureOptions) -> Catalog {
    let function = FunctionDef::new("f")
        .with_signature(
            SignatureDef::new([ColumnType::Int64], ColumnType::Int64).with_options(options),
        )
        .with_signature(SignatureDef::new([ColumnType::String], ColumnType::String));
    Catalog {
        functions: vec![function],
        ..Catalog::default()
    }
}

/// The analyzer's verdict on `sql` against `catalog`: the single output column
/// type, or the error message with newlines flattened.
fn signature_verdict(module: &mut Module, sql: &str, catalog: &Catalog) -> Result<String, String> {
    module
        .analyze_output_columns_in(sql, catalog)
        .map(|columns| format!("{columns:?}"))
        .map_err(|error| error.to_string().replace('\n', " | "))
}

/// Asserts that each exposed `FunctionSignatureOptions` field changes what the
/// analyzer picks, with the same verdicts on every backend, and that options do
/// not interact with the catalog's name-collision checks.
pub fn assert_function_signature_options_change_analysis(new: fn() -> Result<Module, Error>) {
    use LanguageFeature::{NumericType, Qualify};

    let mut module = new().expect("construct the module");
    let options = FunctionSignatureOptions::new;
    let by_int = "SELECT f(1) AS x";
    let by_string = "SELECT f('a') AS x";
    let by_double = "SELECT f(1.5) AS x";

    // Default options behave like no options.
    let plain = overloaded_function(options());
    assert!(
        signature_verdict(&mut module, by_int, &plain).is_ok_and(|v| v.contains("INT64")),
        "default options must keep the INT64 overload"
    );

    // is_hidden: still resolves, but is left out of the error's signature list.
    let hidden = overloaded_function(options().with_is_hidden(true));
    assert!(
        signature_verdict(&mut module, by_int, &hidden).is_ok_and(|v| v.contains("INT64")),
        "a hidden signature still resolves a matching call"
    );
    let error = signature_verdict(&mut module, by_double, &hidden).expect_err("no overload");
    assert!(error.contains("Signature: F(STRING)"), "got {error}");
    assert!(!error.contains("Signature: F(INT64)"), "got {error}");
    let only_hidden = Catalog {
        functions: vec![
            FunctionDef::new("f").with_signature(
                SignatureDef::new([ColumnType::Int64], ColumnType::Int64)
                    .with_options(options().with_is_hidden(true)),
            ),
        ],
        ..Catalog::default()
    };
    let error = signature_verdict(&mut module, by_string, &only_hidden).expect_err("no overload");
    assert!(error.contains("Function not found"), "got {error}");

    // is_internal: never selected.
    let internal = overloaded_function(options().with_is_internal(true));
    let error = signature_verdict(&mut module, by_int, &internal).expect_err("INT64 is internal");
    assert!(error.contains("No matching signature"), "got {error}");
    assert!(
        signature_verdict(&mut module, by_string, &internal).is_ok_and(|v| v.contains("STRING")),
        "the public overload still resolves"
    );

    // required_language_features: chosen only while every feature is enabled.
    let required = overloaded_function(
        options()
            .with_required_language_feature(NumericType)
            .with_required_language_feature(Qualify),
    );
    let int_is_chosen = |module: &mut Module, catalog: &Catalog| {
        signature_verdict(module, by_int, catalog).is_ok_and(|v| v.contains("INT64"))
    };
    assert!(
        int_is_chosen(&mut module, &required),
        "all features are on by default"
    );
    module.enable_only_language_features(&[NumericType]);
    assert!(!int_is_chosen(&mut module, &required), "Qualify is missing");
    module.enable_only_language_features(&[NumericType, Qualify]);
    assert!(
        int_is_chosen(&mut module, &required),
        "both features are on"
    );
    module.disable_language_features(&[Qualify]);
    assert!(
        !int_is_chosen(&mut module, &required),
        "Qualify is disabled"
    );
    // A language version turns on exactly the features it shipped with: QUALIFY
    // arrived in 1.3 (NUMERIC is in no version's set, so it is left out here).
    module.disable_language_features(&[]);
    let qualify_only = overloaded_function(options().with_required_language_feature(Qualify));
    module.set_language_version(LanguageVersion::V1_0);
    assert!(
        !int_is_chosen(&mut module, &qualify_only),
        "V1_0 predates QUALIFY"
    );
    module.set_language_version(LanguageVersion::V1_3);
    assert!(
        int_is_chosen(&mut module, &qualify_only),
        "V1_3 includes QUALIFY"
    );

    // Options do not change the name: a colliding name is still rejected up
    // front, and the module survives it.
    let colliding = Catalog {
        functions: vec![
            FunctionDef::scalar("f", [ColumnType::Int64], ColumnType::Int64).with_signature(
                SignatureDef::new([ColumnType::String], ColumnType::String)
                    .with_options(options().with_is_hidden(true)),
            ),
            FunctionDef::scalar("F", [ColumnType::Int64], ColumnType::Int64),
        ],
        ..Catalog::default()
    };
    let result = module.analyze_statement_in("SELECT 1", &colliding);
    assert!(
        matches!(&result, Err(Error::Protocol(_))),
        "a duplicate name must stay an Error::Protocol, got {result:?}"
    );
    assert!(
        module.analyze_statement("SELECT 1").is_ok(),
        "the module must survive the rejected catalog"
    );
}

/// Every `ErrorMessageMode` must render an analysis error byte for byte the same
/// as the wasmtime baseline, since the mode is applied through the ABI.
pub fn assert_error_message_modes_match_wasmtime(new: fn() -> Result<Module, Error>) {
    const SQL: &str = "SELECT x\nFROM missing_table";

    for mode in [
        ErrorMessageMode::WithPayload,
        ErrorMessageMode::OneLine,
        ErrorMessageMode::MultiLineWithCaret,
    ] {
        let mut engine = new().expect("construct the engine under test");
        let mut wasmtime = Module::new().expect("construct the wasmtime module");
        engine.set_error_message_mode(mode);
        wasmtime.set_error_message_mode(mode);

        let actual = engine.analyze_statement(SQL).expect_err("engine rejects");
        let expected = wasmtime
            .analyze_statement(SQL)
            .expect_err("wasmtime rejects");
        assert_eq!(
            format!("{actual:?}"),
            format!("{expected:?}"),
            "error rendering differs for {mode:?}",
        );
    }
}

/// Name-resolution mode and reservable keywords reach the guest through the ABI,
/// so every observable result must match the wasmtime baseline.
pub fn assert_language_options_settings_match_wasmtime(new: fn() -> Result<Module, Error>) {
    let tables = vec![TableDef {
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
    }];

    for mode in [NameResolutionMode::Default, NameResolutionMode::Strict] {
        let mut engine = new().expect("construct the engine under test");
        let mut wasmtime = Module::new().expect("construct the wasmtime module");
        engine.set_name_resolution_mode(mode);
        wasmtime.set_name_resolution_mode(mode);

        let sql = "SELECT b FROM t, UNNEST(a)";
        assert_eq!(
            format!("{:?}", engine.analyze_output_columns(sql, &tables)),
            format!("{:?}", wasmtime.analyze_output_columns(sql, &tables)),
            "name resolution differs for {mode:?}",
        );
    }

    let configure: [fn(&mut Module); 4] = [
        |_| {},
        |m| m.enable_reservable_keyword("GRAPH_TABLE", true),
        |m| m.enable_all_reservable_keywords(true),
        |m| m.enable_reservable_keyword("SELECT", true),
    ];
    for configure in configure {
        let mut engine = new().expect("construct the engine under test");
        let mut wasmtime = Module::new().expect("construct the wasmtime module");
        configure(&mut engine);
        configure(&mut wasmtime);

        let sql = "SELECT 1 AS GRAPH_TABLE";
        // Twice, since a parse must not drop the setting for what follows.
        for _ in 0..2 {
            assert_eq!(
                format!("{:?}", engine.parse_statement(sql).err()),
                format!("{:?}", wasmtime.parse_statement(sql).err()),
                "parse differs",
            );
            assert_eq!(
                format!("{:?}", engine.analyze_statement(sql).err()),
                format!("{:?}", wasmtime.analyze_statement(sql).err()),
                "analyze differs",
            );
        }
    }
}

/// `SetLanguageVersion` resets the feature set inside the guest, so every
/// observable result must match the wasmtime baseline, alone and combined with
/// the explicit feature settings that are applied after it.
pub fn assert_language_version_matches_wasmtime(new: fn() -> Result<Module, Error>) {
    let sqls = [
        "FROM (SELECT 1 AS a) |> SELECT a",
        "SELECT * FROM (SELECT 1 AS a) PIVOT(SUM(a) FOR a IN (1))",
        "SELECT ARRAY_AGG(x LIMIT 1) FROM UNNEST([1, 2]) x",
        "SELECT CAST(1 AS NUMERIC)",
        "SELECT 1 AS GRAPH_TABLE",
    ];
    let configure: [fn(&mut Module); 8] = [
        |m| m.set_language_version(LanguageVersion::Current),
        |m| m.set_language_version(LanguageVersion::V1_0),
        |m| m.set_language_version(LanguageVersion::V1_1),
        |m| m.set_language_version(LanguageVersion::V1_3),
        |m| {
            m.set_language_version(LanguageVersion::V1_3);
            m.disable_language_features(&[LanguageFeature::AnalyticFunctions]);
        },
        |m| {
            m.set_language_version(LanguageVersion::V1_3);
            m.enable_only_language_features(&[LanguageFeature::NumericType]);
        },
        |m| {
            m.set_language_version(LanguageVersion::V1_3);
            m.enable_reservable_keyword("GRAPH_TABLE", true);
        },
        |m| {
            m.set_language_version(LanguageVersion::V1_3);
            m.set_name_resolution_mode(NameResolutionMode::Strict);
        },
    ];
    for (i, configure) in configure.into_iter().enumerate() {
        let mut engine = new().expect("construct the engine under test");
        let mut wasmtime = Module::new().expect("construct the wasmtime module");
        configure(&mut engine);
        configure(&mut wasmtime);

        for sql in sqls {
            // Twice, since a parse must not drop the setting for what follows.
            for _ in 0..2 {
                assert_eq!(
                    format!("{:?}", engine.parse_statement(sql).err()),
                    format!("{:?}", wasmtime.parse_statement(sql).err()),
                    "parse differs for config {i}: {sql}",
                );
                assert_eq!(
                    format!("{:?}", engine.analyze_statement(sql).err()),
                    format!("{:?}", wasmtime.analyze_statement(sql).err()),
                    "analyze differs for config {i}: {sql}",
                );
            }
        }
    }
}

/// An overloaded function resolves to the signature matching the call's argument
/// types, so the return type follows the arguments, identically on both engines.
pub fn assert_overloaded_function_resolution_matches_wasmtime(new: fn() -> Result<Module, Error>) {
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("my_abs")
                .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64))
                .with_signature(SignatureDef::new(
                    [ColumnType::Float64],
                    ColumnType::Float64,
                ))
                .with_signature(SignatureDef::new(
                    [ColumnType::Int64, ColumnType::Int64],
                    ColumnType::String,
                )),
        ],
        ..Catalog::default()
    };

    for sql in [
        "SELECT my_abs(1) AS r",
        "SELECT my_abs(1.5) AS r",
        "SELECT my_abs(1, 2) AS r",
        "SELECT my_abs('x') AS r",
        "SELECT my_abs() AS r",
    ] {
        let mut engine = new().expect("construct the engine under test");
        let mut wasmtime = Module::new().expect("construct the wasmtime module");
        assert_eq!(
            format!("{:?}", engine.analyze_output_columns_in(sql, &catalog)),
            format!("{:?}", wasmtime.analyze_output_columns_in(sql, &catalog)),
            "overload resolution differs for {sql}",
        );
    }
}

/// Templated argument/return types (ANY TYPE, ARRAY<T>, kind templates) resolve
/// to the same types, and fail with the same errors, as on the wasmtime engine.
pub fn assert_template_function_resolution_matches_wasmtime(new: fn() -> Result<Module, Error>) {
    let catalog = Catalog {
        functions: vec![
            FunctionDef::scalar("ident", [ArgumentType::Any(1)], ArgumentType::Any(1)),
            FunctionDef::scalar("head", [ArgumentType::ArrayAny(1)], ArgumentType::Any(1)),
            FunctionDef::scalar("wrap", [ArgumentType::Any(1)], ArgumentType::ArrayAny(1)),
            FunctionDef::scalar(
                "pair",
                [ArgumentType::Any(1), ArgumentType::Any(1)],
                ArgumentType::Any(1),
            ),
            FunctionDef::scalar(
                "nth",
                [ArgumentType::ArrayAny(1), ColumnType::Int64.into()],
                ArgumentType::Any(1),
            ),
            FunctionDef::scalar("unbound", [ColumnType::Int64], ArgumentType::Any(1)),
            FunctionDef::scalar("st", [ArgumentType::StructAny], ColumnType::Int64),
            FunctionDef::scalar("arb", [ArgumentType::Arbitrary], ColumnType::Int64),
            FunctionDef::new("mixed")
                .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::String))
                .with_signature(SignatureDef::new(
                    [ArgumentType::ArrayAny(1)],
                    ArgumentType::Any(1),
                )),
        ],
        ..Catalog::default()
    };

    for sql in [
        "SELECT ident(1) AS r",
        "SELECT ident('x') AS r",
        "SELECT ident([1, 2]) AS r",
        "SELECT head([1, 2]) AS r",
        "SELECT head(1) AS r",
        "SELECT wrap('a') AS r",
        "SELECT pair(1, 2) AS r",
        "SELECT pair(1, 2.5) AS r",
        "SELECT pair(NULL, 2) AS r",
        "SELECT pair(1, 'a') AS r",
        "SELECT nth(['a'], 0) AS r",
        "SELECT nth(['a'], 'x') AS r",
        "SELECT unbound(1) AS r",
        "SELECT st(STRUCT(1 AS a)) AS r",
        "SELECT st(1) AS r",
        "SELECT arb('x') AS r",
        "SELECT mixed(1) AS a, mixed([TRUE]) AS b",
    ] {
        let mut engine = new().expect("construct the engine under test");
        let mut wasmtime = Module::new().expect("construct the wasmtime module");
        assert_eq!(
            format!("{:?}", engine.analyze_output_columns_in(sql, &catalog)),
            format!("{:?}", wasmtime.analyze_output_columns_in(sql, &catalog)),
            "template resolution differs for {sql}",
        );
    }
}

/// Parse, analyze and format must each report a syntax error's position, and the
/// derived byte offset and token span must land on the offending token — the same
/// answer whichever engine runs the call.
pub fn assert_error_locations(new: fn() -> Result<Module, Error>) {
    // (sql, expected (line, column), expected text of the token span)
    let cases: [(&str, (usize, usize), &str); 3] = [
        ("SELECT a FROM", (1, 14), ""),
        ("SELECT 1 +  , 2", (1, 13), ","),
        ("SELECT\n  1 +  , 2", (2, 8), ","),
    ];
    let mut module = new().expect("construct the engine under test");
    for (sql, (line, column), token) in cases {
        let errors = [
            ("parse_statement", module.parse_statement(sql).map(drop)),
            ("analyze_statement", module.analyze_statement(sql)),
            ("format_sql", module.format_sql(sql).map(drop)),
        ];
        for (api, result) in errors {
            let Err(Error::GoogleSql(err)) = result else {
                panic!("{api}({sql:?}) must be a GoogleSql error, got {result:?}");
            };
            let loc = err
                .location()
                .unwrap_or_else(|| panic!("{api}({sql:?}) lost its location: {err}"));
            assert_eq!((loc.line(), loc.column()), (line, column), "{api}({sql:?})");
            let span = err
                .span(sql)
                .unwrap_or_else(|| panic!("{api}({sql:?}) has no span"));
            assert_eq!(
                sql.get(span.clone()),
                Some(token),
                "{api}({sql:?}) {span:?}"
            );
            assert_eq!(
                span.start,
                loc.offset(sql).expect("offset"),
                "{api}({sql:?})"
            );
        }
    }

    // Expression and type parsers report positions too.
    for (api, result) in [
        (
            "parse_expression",
            module.parse_expression("1 +  , 2").map(drop),
        ),
        ("parse_type", module.parse_type("ARRAY<>").map(drop)),
    ] {
        let Err(Error::GoogleSql(err)) = result else {
            panic!("{api} must be a GoogleSql error, got {result:?}");
        };
        assert!(err.location().is_some(), "{api} lost its location: {err}");
    }
}

fn has_tvf_scan(node: &googlesql::ResolvedNode) -> bool {
    node.kind() == "ResolvedTVFScan" || node.children().iter().any(has_tvf_scan)
}

/// An optional `Relation(schema)` argument (#247), unnamed and named, may be omitted;
/// a supplied input is still checked against the schema and cannot be repeated.
fn assert_optional_relation_schema_tvf(
    module: &mut Module,
    catalog_with: &dyn Fn(TvfDef) -> Catalog,
    schema: impl Fn() -> Vec<ColumnDef>,
    named_r: &googlesql::ArgumentOptions,
) {
    use googlesql::{ArgumentCardinality, ArgumentOptions, TvfArgument};

    // Optional: the cardinality survives the schema, so the argument may be omitted
    // while a supplied one is still checked against the schema.
    for (options, supplied) in [
        (ArgumentOptions::default(), "TABLE t"),
        (named_r.clone(), "r => (SELECT 1 AS a)"),
    ] {
        let catalog = catalog_with(
            TvfDef::new("f", [column("a")])
                .with_arguments([TvfArgument::Relation(schema())])
                .with_cardinalities([ArgumentCardinality::Optional])
                .with_argument_options([options]),
        );
        for sql in [
            "SELECT * FROM f()".to_owned(),
            format!("SELECT * FROM f({supplied})"),
        ] {
            module
                .analyze_statement_in(&sql, &catalog)
                .unwrap_or_else(|e| panic!("optional: {sql} must resolve: {e:?}"));
        }
        let tree = module
            .resolved_tree_in("SELECT * FROM f()", &catalog)
            .expect("resolved tree")
            .expect("a resolved tree");
        assert!(has_tvf_scan(&tree), "a TVF scan is expected in {tree:?}");
        let wrong = module.analyze_statement_in("SELECT * FROM f((SELECT 'x' AS a))", &catalog);
        assert!(
            matches!(wrong, Err(Error::GoogleSql(_))),
            "a wrong-typed optional input must be rejected: {wrong:?}"
        );
        let twice = module.analyze_statement_in("SELECT * FROM f(TABLE t, TABLE t)", &catalog);
        assert!(
            matches!(twice, Err(Error::GoogleSql(_))),
            "an optional relation is not repeated: {twice:?}"
        );
    }
}

/// A `Relation(schema)` TVF argument can be required, named (#261) and optional
/// (#247): the name resolves, an optional one may be omitted, the schema is still
/// enforced, and the resolved tree is produced. No relation can be repeated (an
/// upstream `CHECK`); that is an `Error::Protocol` naming the cause, and leaves the
/// module usable.
pub fn assert_named_relation_schema_tvf(new: fn() -> Result<Module, Error>) {
    use googlesql::{ArgumentCardinality, ArgumentOptions, TvfArgument};

    let mut module = new().expect("construct the module");
    let schema = || {
        vec![ColumnDef {
            name: "a".to_owned(),
            ty: ColumnType::Int64,
        }]
    };
    let catalog_with = |tvf: TvfDef| Catalog {
        tables: vec![TableDef {
            name: "t".to_owned(),
            columns: schema(),
        }],
        table_functions: vec![tvf],
        ..Catalog::default()
    };
    let named_r = ArgumentOptions {
        name: Some("r".to_owned()),
        ..ArgumentOptions::default()
    };

    let catalog = catalog_with(
        TvfDef::new("f", [column("a")])
            .with_arguments([TvfArgument::Relation(schema())])
            .with_argument_options([named_r.clone()]),
    );
    for sql in [
        "SELECT * FROM f(r => (SELECT 1 AS a))",
        "SELECT * FROM f((SELECT 1 AS a))",
        "SELECT * FROM f(TABLE t)",
    ] {
        module
            .analyze_statement_in(sql, &catalog)
            .unwrap_or_else(|e| panic!("{sql} must resolve: {e:?}"));
    }
    let tree = module
        .resolved_tree_in("SELECT * FROM f(r => (SELECT 1 AS a))", &catalog)
        .expect("resolved tree")
        .expect("a resolved tree");
    assert!(has_tvf_scan(&tree), "a TVF scan is expected in {tree:?}");
    // The schema is still enforced through the name.
    let wrong = module.analyze_statement_in("SELECT * FROM f(r => (SELECT 'x' AS a))", &catalog);
    assert!(
        matches!(wrong, Err(Error::GoogleSql(_))),
        "a wrong-typed input must be rejected: {wrong:?}"
    );
    let unknown =
        module.analyze_statement_in("SELECT * FROM f(other => (SELECT 1 AS a))", &catalog);
    assert!(
        matches!(unknown, Err(Error::GoogleSql(_))),
        "an unknown name must be rejected: {unknown:?}"
    );

    assert_optional_relation_schema_tvf(&mut module, &catalog_with, schema, &named_r);

    let rejected = [
        (
            ArgumentCardinality::Repeated,
            ArgumentOptions::default(),
            "repeated relation",
            "upstream",
        ),
        (
            ArgumentCardinality::Repeated,
            named_r,
            "repeated relation",
            "upstream",
        ),
    ];
    for (cardinality, options, what, why) in rejected {
        let catalog = catalog_with(
            TvfDef::new("f", [column("a")])
                .with_arguments([TvfArgument::Relation(schema())])
                .with_cardinalities([cardinality])
                .with_argument_options([options]),
        );
        match module.analyze_statement_in("SELECT * FROM f(TABLE t)", &catalog) {
            Err(Error::Protocol(message)) => assert!(
                message.contains(what) && message.contains(why),
                "the {cardinality:?} rejection must explain its cause ({what}, {why}): {message}"
            ),
            other => panic!("{cardinality:?} must be an Error::Protocol, got {other:?}"),
        }
    }
    module
        .analyze_statement("SELECT 1")
        .expect("the module is still usable after the rejections");
}
