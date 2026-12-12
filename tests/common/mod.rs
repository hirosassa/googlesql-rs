//! Shared by the native-engine integration tests (`tests/native.rs`,
//! `tests/native_ffi.rs`) that check deeply nested SQL is rejected with an
//! ordinary `Error` instead of overflowing the host's native stack.
#![allow(
    clippy::expect_used,
    reason = "test code: a failed setup step should surface as a panic"
)]

use googlesql::{
    Catalog, ColumnDef, ColumnType, ConstantDef, ConstantValue, EnumDef, EnumValue, Error,
    FunctionDef, GraphEdgeTableDef, GraphLabelDef, GraphNodeReferenceDef, GraphNodeTableDef,
    GraphPropertyDef, Module, NamedCatalog, NamedType, ProcedureDef, PropertyGraphDef, TableDef,
    TvfDef,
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
    TvfDef {
        name: name.into(),
        arguments: vec![],
        columns: vec![column("a")],
    }
}

fn procedure(name: &str) -> ProcedureDef {
    ProcedureDef {
        name: name.into(),
        arguments: vec![],
    }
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
