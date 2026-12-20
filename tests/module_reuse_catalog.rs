//! One `Module` analyzing many catalogs: a registration that fails, or a
//! different catalog analyzed in between, must not degrade later analyses
//! (the failure mode fixed in #252 for language features), on every backend.
#![cfg(all(feature = "native-ffi", feature = "wasmtime"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use googlesql::{
    ArgumentCardinality, Catalog, ColumnDef, ColumnType, Error, FunctionDef, FunctionKind,
    FunctionOptions, Module, ProcedureDef, SignatureDef, TableDef, TvfArgument, TvfDef,
    WindowOrderSupport,
};

const PIPE: &str = "FROM t |> WHERE a > 1";

fn backends() -> Vec<(&'static str, Module)> {
    vec![
        ("wasmtime", Module::new().expect("wasmtime module")),
        ("native-ffi", Module::new_native_ffi().expect("ffi module")),
    ]
}

fn t() -> TableDef {
    TableDef {
        name: "t".to_owned(),
        columns: vec![ColumnDef {
            name: "a".to_owned(),
            ty: ColumnType::Int64,
        }],
    }
}

fn tvf_catalog(tvf: TvfDef) -> Catalog {
    Catalog {
        tables: vec![t()],
        table_functions: vec![tvf],
        ..Catalog::default()
    }
}

fn good_tvf() -> TvfDef {
    TvfDef::new(
        "f",
        vec![ColumnDef {
            name: "v".to_owned(),
            ty: ColumnType::Int64,
        }],
    )
    .with_arguments([TvfArgument::Scalar(ColumnType::Int64)])
}

fn procedure_catalog() -> Catalog {
    Catalog {
        procedures: vec![
            ProcedureDef::new("p")
                .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64)),
        ],
        ..Catalog::default()
    }
}

fn window_catalog(support: WindowOrderSupport) -> Catalog {
    Catalog {
        tables: vec![t()],
        functions: vec![
            FunctionDef::new("f")
                .with_kind(FunctionKind::Analytic)
                .with_options(
                    FunctionOptions::new()
                        .with_supports_over_clause(true)
                        .with_window_ordering_support(support),
                )
                .with_signature(SignatureDef::new([ColumnType::Int64], ColumnType::Int64)),
        ],
        ..Catalog::default()
    }
}

/// Everything below must hold on a module that has already seen failures.
fn assert_all_still_work(name: &str, module: &mut Module) {
    let tvf = tvf_catalog(good_tvf());
    assert!(
        module
            .analyze_statement_in("SELECT * FROM f(1)", &tvf)
            .is_ok(),
        "{name}: tvf"
    );
    assert!(
        module
            .analyze_statement_in("CALL p(1)", &procedure_catalog())
            .is_ok(),
        "{name}: procedure"
    );
    let required = window_catalog(WindowOrderSupport::Required);
    assert!(
        module
            .analyze_statement_in("SELECT f(a) OVER (ORDER BY a) FROM t", &required)
            .is_ok(),
        "{name}: window ordered"
    );
    assert!(
        matches!(
            module.analyze_statement_in("SELECT f(a) OVER () FROM t", &required),
            Err(Error::GoogleSql(_))
        ),
        "{name}: window Required must still reject an empty OVER"
    );
    assert!(
        module.parse_statement(PIPE).is_ok(),
        "{name}: language features"
    );
}

#[test]
fn catalogs_with_tvfs_procedures_and_windows_alternate_without_degrading() {
    for (name, mut module) in backends() {
        for _ in 0..3 {
            assert_all_still_work(name, &mut module);
        }
    }
}

#[test]
fn a_rejected_registration_does_not_degrade_the_next_analysis() {
    for (name, mut module) in backends() {
        // A repeated relation argument is rejected up front in Rust; an optional
        // argument before a repeated one is rejected by GoogleSQL itself.
        let bad_tvf = tvf_catalog(
            TvfDef::new("f", vec![])
                .with_arguments([TvfArgument::AnyRelation])
                .with_cardinalities([ArgumentCardinality::Repeated]),
        );
        let bad_proc = Catalog {
            procedures: vec![
                ProcedureDef::new("p").with_signature(
                    SignatureDef::new([ColumnType::Int64, ColumnType::Int64], ColumnType::Int64)
                        .with_cardinalities([
                            ArgumentCardinality::Optional,
                            ArgumentCardinality::Repeated,
                        ]),
                ),
            ],
            ..Catalog::default()
        };
        for _ in 0..2 {
            assert!(
                module
                    .analyze_statement_in("SELECT * FROM f(TABLE t)", &bad_tvf)
                    .is_err(),
                "{name}: bad tvf"
            );
            assert!(
                module.analyze_statement_in("CALL p(1)", &bad_proc).is_err(),
                "{name}: bad procedure"
            );
            assert_all_still_work(name, &mut module);
        }
    }
}

#[test]
fn language_features_survive_catalog_analysis_interleaved_with_parses() {
    for (name, mut module) in backends() {
        let tvf = tvf_catalog(good_tvf());
        for _ in 0..3 {
            assert!(module.parse_statement(PIPE).is_ok(), "{name}: parse first");
            assert!(
                module
                    .analyze_statement_in("SELECT * FROM f(1)", &tvf)
                    .is_ok(),
                "{name}"
            );
            assert!(module.parse_statement(PIPE).is_ok(), "{name}: parse after");
        }
    }
}
