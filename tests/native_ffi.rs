//! Public-API differential test for the native-ffi (C-ABI staticlib) backend.
//!
//! Exercises the same entry point an external crate uses —
//! `Module::new_native_ffi` — and checks it agrees with the default wasmtime
//! engine through the backend-agnostic methods. The `analyze` case in
//! particular drives the WASI/timezone path across the C ABI, which is the part
//! most likely to break at the boundary.
//!
//! Built only when both `native-ffi` (the engine under test) and `wasmtime` (the
//! baseline it is compared against via `Module::new`) are enabled; run it with
//! `--features wasmtime,native-ffi`. docs.rs and the single-backend builds never
//! see this file.
#![cfg(all(feature = "native-ffi", feature = "wasmtime"))]
#![allow(
    clippy::expect_used,
    reason = "test code: a failed setup step should surface as a panic"
)]

use googlesql::{
    ArgumentType, Catalog, ColumnDef, ColumnType, ErrorMessageMode, FunctionDef, LanguageFeature,
    LanguageVersion, Module, NameResolutionMode, SignatureDef, TableDef,
};

mod common;

/// A non-trivial statement: join + filter + order + limit, so parse and format
/// both walk a deep tree rather than a single node.
const SQL: &str = "SELECT u.id, u.name FROM users AS u \
     WHERE u.id > 10 ORDER BY u.name LIMIT 100";

/// The native-ffi engine is constructible from the public API and, driven
/// through the same backend-agnostic methods as the default engine, agrees with
/// it byte for byte across parse, format, and analyze.
#[test]
fn new_native_ffi_matches_wasmtime() {
    let mut ffi = Module::new_native_ffi().expect("construct the native-ffi module");
    let mut wasmtime = Module::new().expect("construct the wasmtime module");

    assert_eq!(
        ffi.format_sql(SQL).expect("native-ffi format_sql"),
        wasmtime.format_sql(SQL).expect("wasmtime format_sql"),
        "native-ffi must format identically to wasmtime through the public API",
    );

    assert_eq!(
        ffi.parse_statement(SQL)
            .expect("native-ffi parse")
            .canonical_sql(),
        wasmtime
            .parse_statement(SQL)
            .expect("wasmtime parse")
            .canonical_sql(),
        "native-ffi must parse to the same canonical SQL as wasmtime",
    );

    // Analyze drives the AnalyzerOptions timezone lookup, which reads absolute
    // paths through the WASI preopen; comparing the Debug form avoids requiring
    // `PartialEq` on the output type while still catching any divergence.
    assert_eq!(
        format!(
            "{:?}",
            ffi.analyze_output_columns("SELECT 1", &[])
                .expect("native-ffi analyze")
        ),
        format!(
            "{:?}",
            wasmtime
                .analyze_output_columns("SELECT 1", &[])
                .expect("wasmtime analyze")
        ),
        "native-ffi must analyze identically to wasmtime (WASI/timezone path)",
    );
}

/// A guest-side failure (here, a syntactically invalid statement) must surface
/// as an `Err` across the C ABI — the staticlib turns the guest's error into a
/// status the shim maps to `Error`, rather than unwinding across `extern "C"` or
/// aborting the process. Both engines must reject the same input, so this also
/// pins that the error path, not just the happy path, agrees with wasmtime.
#[test]
fn native_ffi_surfaces_errors_like_wasmtime() {
    const INVALID: &str = "SELECT FROM WHERE ORDER BY";

    let mut ffi = Module::new_native_ffi().expect("construct the native-ffi module");
    let mut wasmtime = Module::new().expect("construct the wasmtime module");

    let ffi_result = ffi.parse_statement(INVALID);
    let wasmtime_result = wasmtime.parse_statement(INVALID);

    assert!(
        ffi_result.is_err(),
        "native-ffi must reject invalid SQL with an Err (not a crash), got {ffi_result:?}",
    );
    assert!(
        wasmtime_result.is_err(),
        "sanity: wasmtime must also reject the same invalid SQL, got {wasmtime_result:?}",
    );
}

/// The cdylib's guest is generated with a call-depth limit, so SQL nested far
/// deeper than any real query returns an `Error` instead of overflowing the host
/// stack (which would abort the whole test process).
#[test]
fn deeply_nested_sql_is_an_error_not_a_stack_overflow() {
    common::assert_deep_sql_is_an_error(Module::new_native_ffi);
}

/// Every `ErrorMessageMode` must render an analysis error byte for byte the same
/// as the wasmtime baseline, since the mode is applied through the ABI.
#[test]
fn native_ffi_error_message_modes_match_wasmtime() {
    const SQL: &str = "SELECT x\nFROM missing_table";

    for mode in [
        ErrorMessageMode::WithPayload,
        ErrorMessageMode::OneLine,
        ErrorMessageMode::MultiLineWithCaret,
    ] {
        let mut engine = Module::new_native_ffi().expect("construct the engine under test");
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
#[test]
fn native_ffi_language_options_settings_match_wasmtime() {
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
        let mut engine = Module::new_native_ffi().expect("construct the engine under test");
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
        let mut engine = Module::new_native_ffi().expect("construct the engine under test");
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
#[test]
fn native_ffi_language_version_matches_wasmtime() {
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
        let mut engine = Module::new_native_ffi().expect("construct the engine under test");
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
#[test]
fn overloaded_function_resolution_matches_wasmtime() {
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
        let mut engine = Module::new_native_ffi().expect("construct the engine under test");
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
#[test]
fn template_function_resolution_matches_wasmtime() {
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
        let mut engine = Module::new_native_ffi().expect("construct the engine under test");
        let mut wasmtime = Module::new().expect("construct the wasmtime module");
        assert_eq!(
            format!("{:?}", engine.analyze_output_columns_in(sql, &catalog)),
            format!("{:?}", wasmtime.analyze_output_columns_in(sql, &catalog)),
            "template resolution differs for {sql}",
        );
    }
}

/// A catalog function whose name collides with a builtin, or with another
/// function in the same catalog, is an `Error` rather than a guest abort, and
/// does not poison the instance.
#[test]
fn colliding_function_names_are_errors_and_do_not_poison() {
    common::assert_colliding_function_names_are_errors(Module::new_native_ffi);
}

/// A catalog entry registered twice in one namespace (tables, constants, TVFs,
/// procedures, connections, types, enums, property graphs, sub-catalogs, graph
/// labels) is an `Error` rather than a guest abort, and does not poison the instance.
#[test]
fn colliding_catalog_names_are_errors_and_do_not_poison() {
    common::assert_colliding_catalog_names_are_errors(Module::new_native_ffi);
}

/// `FunctionKind::Analytic` and the `FunctionOptions` flags change what the
/// analyzer accepts, and a scalar function with OVER is an error, not an abort.
#[test]
fn function_options_change_analysis() {
    common::assert_function_options_change_analysis(Module::new_native_ffi);
}

/// Each exposed `FunctionSignatureOptions` field changes which overload the
/// analyzer picks (or reports).
#[test]
fn function_signature_options_change_analysis() {
    common::assert_function_signature_options_change_analysis(Module::new_native_ffi);
}
