//! Pins the formatter's current (wrong) output for a column named `QUALIFY`.
//!
//! `QUALIFY` is a non-reserved keyword, so `SELECT 1, QUALIFY W` parses as two select
//! items (`1`, and column `QUALIFY` aliased `W`). the upstream engine's own unparser prints the
//! second item as a `QUALIFY` clause, dropping the comma. The output still parses, but
//! as a different statement (a `QUALIFY` clause), so the meaning changes silently.
//! See <https://github.com/hirosassa/googlesql-rs/issues/251>.
//!
//! The expected values below are the *current, incorrect* behavior. Once upstream is
//! fixed, update `BUGGY_FORMAT` to the corrected text (the same statement with the
//! comma kept) and drop the "pinned bug" wording.
//!
//! Built only when both backends are enabled (`--features wasmtime,native-ffi`), so the
//! pin covers the wasmtime engine and the native-ffi engine alike.
#![cfg(all(feature = "native-ffi", feature = "wasmtime"))]
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed setup step should surface as a panic"
)]

use googlesql::Module;

const INPUT: &str = "SELECT 1,QUALIFY W";

/// Pinned bug (#251): the comma is gone and `QUALIFY W` reads as a clause.
const BUGGY_FORMAT: &str = "SELECT\n  1\nQUALIFY W;";

/// Backtick-quoting the column keeps it a select item.
const QUOTED_INPUT: &str = "SELECT 1, `QUALIFY` W";
const QUOTED_FORMAT: &str = "SELECT\n  1,\n  `QUALIFY` AS W;";

/// A qualified reference is never taken for a clause, even unquoted.
const QUALIFIED_INPUT: &str = "SELECT 1, t.QUALIFY W FROM t";
const QUALIFIED_FORMAT: &str = "SELECT\n  1,\n  t.`QUALIFY` AS W\nFROM\n  t;";

fn check(label: &str, mut module: Module) {
    assert_eq!(
        module.format_sql(INPUT).expect("format"),
        BUGGY_FORMAT,
        "{label}: pinned bug #251 changed; if upstream is fixed, update BUGGY_FORMAT",
    );
    // The accepted input and its (wrong) output are different statements even though
    // both parse: the output has lost the comma.
    module
        .parse_statement(BUGGY_FORMAT)
        .expect("the wrongly formatted text still parses");

    assert_eq!(
        module.format_sql(QUOTED_INPUT).expect("format quoted"),
        QUOTED_FORMAT,
        "{label}: backtick-quoting the column name is the workaround",
    );
    assert_eq!(
        module
            .format_sql(QUALIFIED_INPUT)
            .expect("format qualified"),
        QUALIFIED_FORMAT,
        "{label}: a qualified column reference formats correctly",
    );
}

#[test]
fn qualify_column_name_format_is_pinned_on_wasmtime() {
    check("wasmtime", Module::new().expect("wasmtime module"));
}

#[test]
fn qualify_column_name_format_is_pinned_on_native_ffi() {
    check(
        "native-ffi",
        Module::new_native_ffi().expect("native-ffi module"),
    );
}
