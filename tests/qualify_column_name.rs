//! Pins how a column named `QUALIFY` right after a comma is read.
//!
//! `GoogleSQL` accepts a trailing comma in the select list (`SELECT 1, FROM t`), and
//! `QUALIFY` is a non-reserved keyword. So in `SELECT 1,QUALIFY W` the parser reads
//! `1,` as a select list with a trailing comma and `QUALIFY W` as a `QUALIFY` clause,
//! not as a second select item. `format_sql` (parse + unparse) prints exactly what the
//! parser produced and does not change the statement's meaning.
//! See <https://github.com/hirosassa/googlesql-rs/issues/251>.
//!
//! Built only when both backends are enabled (`--features wasmtime,native-ffi`), so the
//! pins cover the wasmtime engine and the native-ffi engine alike.
#![cfg(all(feature = "native-ffi", feature = "wasmtime"))]
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed setup step should surface as a panic"
)]

use googlesql::{Error, Module};

/// Read as `1,` plus a `QUALIFY` clause.
const INPUT: &str = "SELECT 1,QUALIFY W";
const INPUT_FORMAT: &str = "SELECT\n  1\nQUALIFY W;";
const INPUT_CANONICAL: &str = "SELECT\n  1\nQUALIFY W\n";

/// A clause cannot be followed by `FROM`, or by a further select item.
const CLAUSE_THEN_FROM: &str = "SELECT 1, QUALIFY W FROM t";
const CLAUSE_THEN_ITEM: &str = "SELECT 1, QUALIFY W, 2";

/// Backtick-quoting the column keeps it a select item.
const QUOTED_INPUT: &str = "SELECT 1, `QUALIFY` W";
const QUOTED_FORMAT: &str = "SELECT\n  1,\n  `QUALIFY` AS W;";

/// A qualified reference is never taken for a clause, even unquoted.
const QUALIFIED_INPUT: &str = "SELECT 1, t.QUALIFY W FROM t";
const QUALIFIED_FORMAT: &str = "SELECT\n  1,\n  t.`QUALIFY` AS W\nFROM\n  t;";

fn check(label: &str, mut module: Module) {
    // The parser itself holds a clause, so the unparser is faithful.
    let parsed = module.parse_statement(INPUT).expect("parse");
    assert_eq!(
        parsed.canonical_sql(),
        INPUT_CANONICAL,
        "{label}: the parser reads `QUALIFY W` as a clause",
    );
    assert_eq!(
        module.format_sql(INPUT).expect("format"),
        INPUT_FORMAT,
        "{label}: format_sql prints the clause the parser produced",
    );
    // Formatting does not change the meaning: the output is the same tree.
    let reparsed = module.parse_statement(INPUT_FORMAT).expect("reparse");
    assert_eq!(
        reparsed.canonical_sql(),
        INPUT_CANONICAL,
        "{label}: the formatted text re-parses to the same statement",
    );

    // Had `QUALIFY W` been an aliased column, the second input would be valid.
    for sql in [CLAUSE_THEN_FROM, CLAUSE_THEN_ITEM] {
        assert!(
            matches!(module.parse_statement(sql), Err(Error::GoogleSql(_))),
            "{label}: {sql:?} must be a syntax error",
        );
    }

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
fn qualify_after_a_comma_is_a_clause_on_wasmtime() {
    check("wasmtime", Module::new().expect("wasmtime module"));
}

#[test]
fn qualify_after_a_comma_is_a_clause_on_native_ffi() {
    check(
        "native-ffi",
        Module::new_native_ffi().expect("native-ffi module"),
    );
}
