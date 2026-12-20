//! Edge cases of structured error positions (`ErrorLocation`, `SqlError::span`)
//! that the unit tests in `src/error.rs` cannot reach: they need the position
//! `GoogleSQL` itself reports for CRLF input, later lines and astral characters.
#![cfg(all(feature = "native-ffi", feature = "wasmtime"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    reason = "test code"
)]

use googlesql::{Error, Module, SqlError};

fn backends() -> Vec<(&'static str, Module)> {
    vec![
        ("wasmtime", Module::new().expect("wasmtime module")),
        ("native-ffi", Module::new_native_ffi().expect("ffi module")),
    ]
}

fn analysis_error(module: &mut Module, sql: &str) -> SqlError {
    match module.analyze_statement_with_catalog(sql, &[]) {
        Err(Error::GoogleSql(err)) => err,
        other => panic!("expected a GoogleSql error for {sql:?}, got {other:?}"),
    }
}

/// The text the error's span selects, asserting it resolves at all.
fn spanned<'a>(err: &SqlError, sql: &'a str) -> &'a str {
    let span = err
        .span(sql)
        .unwrap_or_else(|| panic!("no span for {err:?} in {sql:?}"));
    &sql[span]
}

#[test]
fn span_selects_the_offending_token_after_multibyte_text_on_a_later_line() {
    // Line 2 holds 2-, 3- and 4-byte characters before the bad name, so the
    // code-point column and the byte offset diverge by a different amount for
    // each character class.
    let sql = "SELECT 1,\n  'é日😀' AS x, missing_col";
    for (name, mut module) in backends() {
        let err = analysis_error(&mut module, sql);
        let loc = err.location().unwrap();
        assert_eq!(loc.line(), 2, "{name}");
        assert_eq!(spanned(&err, sql), "missing_col", "{name}");
    }
}

#[test]
fn span_resolves_on_crlf_input() {
    // `\r` is part of the previous line, so it must not shift the next line's
    // columns.
    let sql = "SELECT 1,\r\n  missing_col";
    for (name, mut module) in backends() {
        let err = analysis_error(&mut module, sql);
        assert_eq!(err.location().unwrap().line(), 2, "{name}");
        assert_eq!(spanned(&err, sql), "missing_col", "{name}");
    }
}

#[test]
fn syntax_error_span_starts_at_the_offset_and_stays_in_bounds() {
    for sql in ["SELECT a FROM", "SELECT 'é日😀' FROM", "SELECT 1,\n  FROM"] {
        for (name, mut module) in backends() {
            let err = analysis_error(&mut module, sql);
            let offset = err.location().unwrap().offset(sql).unwrap();
            assert!(offset <= sql.len(), "{name}: {sql:?} offset {offset}");
            assert!(sql.is_char_boundary(offset), "{name}: {sql:?}");
            let span = err.span(sql).unwrap();
            assert_eq!(span.start, offset, "{name}: {sql:?}");
            assert!(span.end <= sql.len(), "{name}: {sql:?}");
        }
    }
}

#[test]
fn span_does_not_apply_a_location_to_a_different_text() {
    // The location belongs to the SQL that was analyzed; a shorter text must
    // yield `None` rather than a wrapped or panicking range.
    let sql = "SELECT 1,\n  missing_col";
    let mut module = Module::new().unwrap();
    let err = analysis_error(&mut module, sql);
    assert_eq!(err.span("SELECT 1"), None);
    assert_eq!(err.span(""), None);
}
