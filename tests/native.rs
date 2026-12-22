//! Public-API smoke test for the native (wasm2rs) backend.
//!
//! This exercises the same entry point an external crate uses —
//! `Module::new_native` — so it fails to compile if that constructor is not
//! `pub`. It complements the in-crate differential tests (which reach the native
//! engine through crate-internal paths) by pinning the public surface itself.
//!
//! Built only when both `native` (the engine under test, which pulls in the
//! generated `guest` crate) and `wasmtime` (the baseline it is compared against
//! via `Module::new`) are enabled; run it with `--features wasmtime,native`.
//! docs.rs and the single-backend builds never see this file.
#![cfg(all(feature = "native", feature = "wasmtime"))]
#![allow(
    clippy::expect_used,
    reason = "test code: a failed setup step should surface as a panic"
)]

use googlesql::Module;

mod common;

/// The native engine is constructible from the public API and, driven through
/// the same backend-agnostic methods as the default engine, agrees with it.
#[test]
fn new_native_is_usable_from_the_public_api() {
    let mut native = Module::new_native().expect("construct the native module");
    let mut wasmtime = Module::new().expect("construct the wasmtime module");

    let sql = "select 1 as n";
    assert_eq!(
        native.format_sql(sql).expect("native format_sql"),
        wasmtime.format_sql(sql).expect("wasmtime format_sql"),
        "the native backend must format identically to wasmtime through the public API",
    );
}

/// The guest is generated with a call-depth limit, so SQL nested far deeper than
/// any real query returns an `Error` instead of overflowing the host stack (which
/// would abort the whole test process).
#[test]
fn deeply_nested_sql_is_an_error_not_a_stack_overflow() {
    common::assert_deep_sql_is_an_error(Module::new_native);
}

/// Every `ErrorMessageMode` must render an analysis error byte for byte the same
/// as the wasmtime baseline, since the mode is applied through the ABI.
#[test]
fn native_error_message_modes_match_wasmtime() {
    common::assert_error_message_modes_match_wasmtime(Module::new_native);
}

/// Name-resolution mode and reservable keywords reach the guest through the ABI,
/// so every observable result must match the wasmtime baseline.
#[test]
fn native_language_options_settings_match_wasmtime() {
    common::assert_language_options_settings_match_wasmtime(Module::new_native);
}

/// `SetLanguageVersion` resets the feature set inside the guest, so every
/// observable result must match the wasmtime baseline, alone and combined with
/// the explicit feature settings that are applied after it.
#[test]
fn native_language_version_matches_wasmtime() {
    common::assert_language_version_matches_wasmtime(Module::new_native);
}

/// An overloaded function resolves to the signature matching the call's argument
/// types, so the return type follows the arguments, identically on both engines.
#[test]
fn overloaded_function_resolution_matches_wasmtime() {
    common::assert_overloaded_function_resolution_matches_wasmtime(Module::new_native);
}

/// Templated argument/return types (ANY TYPE, ARRAY<T>, kind templates) resolve
/// to the same types, and fail with the same errors, as on the wasmtime engine.
#[test]
fn template_function_resolution_matches_wasmtime() {
    common::assert_template_function_resolution_matches_wasmtime(Module::new_native);
}

/// A catalog function whose name collides with a builtin, or with another
/// function in the same catalog, is an `Error` rather than a guest abort, and
/// does not poison the instance.
#[test]
fn colliding_function_names_are_errors_and_do_not_poison() {
    common::assert_colliding_function_names_are_errors(Module::new_native);
}

/// A catalog entry registered twice in one namespace (tables, constants, TVFs,
/// procedures, connections, types, enums, property graphs, sub-catalogs, graph
/// labels) is an `Error` rather than a guest abort, and does not poison the instance.
#[test]
fn colliding_catalog_names_are_errors_and_do_not_poison() {
    common::assert_colliding_catalog_names_are_errors(Module::new_native);
}

/// `FunctionKind::Analytic` and the `FunctionOptions` flags change what the
/// analyzer accepts, and a scalar function with OVER is an error, not an abort.
#[test]
fn function_options_change_analysis() {
    common::assert_function_options_change_analysis(Module::new_native);
}

/// Each exposed `FunctionSignatureOptions` field changes which overload the
/// analyzer picks (or reports).
#[test]
fn function_signature_options_change_analysis() {
    common::assert_function_signature_options_change_analysis(Module::new_native);
}

/// Parse, analyze and format errors all carry a position whose offset and token
/// span land on the offending token.
#[test]
fn native_error_locations_are_structured() {
    common::assert_error_locations(Module::new_native);
}

/// A required `Relation(schema)` TVF argument can be named; optional and repeated are
/// rejected with the cause.
#[test]
fn named_relation_schema_tvf_argument() {
    common::assert_named_relation_schema_tvf(Module::new_native);
}
