//! Property tests for the formatter, run on the real engine (no mocks).
//!
//! Two invariants are checked for every input `GoogleSQL` accepts:
//!
//! 1. **Re-parsable**: the formatted text parses again.
//! 2. **Idempotent**: `format(format(x)) == format(x)`.
//!
//! Inputs come from the SQL strings the other test files already use
//! (`tests/data/sql_corpus.sql`) and from a small `proptest` grammar over
//! expressions, `SELECT`, `JOIN` and subqueries. Inputs the engine rejects are
//! skipped: an `Error::GoogleSql` is a normal answer, not a failure. Any other
//! `Error` means the engine itself failed and fails the test.
//!
//! The backend follows the enabled features (`Module::new`), so CI runs this file
//! once against wasmtime and once against `native-ffi`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    reason = "test code"
)]

use std::cell::RefCell;
use std::fmt::Write as _;

use googlesql::{Error, Module};
use proptest::prelude::*;

thread_local! {
    // Building a `Module` is expensive, so each test thread reuses one. It is
    // dropped whenever an engine-level error leaves it in an unknown state
    // (e.g. poisoned by a trap), so one bad case cannot cascade into the rest.
    static MODULE: RefCell<Option<Module>> = const { RefCell::new(None) };
}

fn with_module<T>(f: impl FnOnce(&mut Module) -> Result<T, Error>) -> Result<T, Error> {
    MODULE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let module = match slot.as_mut() {
            Some(module) => module,
            None => slot.insert(Module::new()?),
        };
        let result = f(module);
        if matches!(&result, Err(e) if !matches!(e, Error::GoogleSql(_))) {
            *slot = None;
        }
        result
    })
}

/// Checks both invariants for `sql`; `Ok(false)` when `GoogleSQL` rejects it.
fn check_format_invariants(sql: &str) -> Result<bool, String> {
    with_module(|m| {
        let once = match m.format_sql(sql) {
            Ok(once) => once,
            Err(Error::GoogleSql(_)) => return Ok(Ok(false)),
            Err(e) => return Err(e),
        };
        // A formatted statement must be accepted again, and formatting it again
        // must change nothing.
        // `parse_statements` reports a syntax error through `error()`, not `Err`.
        // Compared with the input's own parse: `parse_statements` also rejects
        // statements that need a language feature this module does not enable
        // (e.g. `QUALIFY`), which says nothing about the formatter.
        let original_parses = m.parse_statements(sql)?.is_complete();
        let reparsed = m.parse_statements(&once)?;
        if original_parses && (!reparsed.is_complete() || reparsed.statements().is_empty()) {
            return Ok(Err(format!(
                "formatted output does not re-parse ({:?}):\ninput:  {sql:?}\noutput: {once:?}",
                reparsed.error()
            )));
        }
        let twice = m.format_sql(&once)?;
        if twice != once {
            return Ok(Err(format!(
                "format is not idempotent:\ninput: {sql:?}\nonce:  {once:?}\ntwice: {twice:?}"
            )));
        }
        Ok(Ok(true))
    })
    .map_err(|e| format!("engine failure on {sql:?}: {e}"))?
}

#[test]
fn formatter_is_idempotent_and_reparsable_on_the_existing_corpus() {
    let corpus = include_str!("data/sql_corpus.sql");
    let mut accepted = 0_usize;
    let mut failures = Vec::new();
    for sql in corpus.lines().filter(|l| !l.trim().is_empty()) {
        match check_format_invariants(sql) {
            Ok(true) => accepted += 1,
            Ok(false) => {}
            Err(msg) => failures.push(msg),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    // Guards against the corpus silently degrading into inputs nobody parses.
    assert!(accepted >= 100, "only {accepted} corpus statements parsed");
}

// `qualify` is deliberately absent: a column named QUALIFY is printed as a clause
// by the upstream formatter and no longer parses (#251).
fn ident() -> impl Strategy<Value = String> {
    prop::sample::select(vec!["a", "b", "c", "x", "y", "t1", "t2", "col_1"]).prop_map(String::from)
}

fn literal() -> impl Strategy<Value = String> {
    prop_oneof![
        (0_u32..1000).prop_map(|n| n.to_string()),
        (0_u32..100, 0_u32..100).prop_map(|(a, b)| format!("{a}.{b}")),
        "[a-z ]{0,6}".prop_map(|s| format!("'{s}'")),
        Just("NULL".to_string()),
        Just("TRUE".to_string()),
        Just("FALSE".to_string()),
    ]
}

fn binary_op() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "+", "-", "*", "/", "=", "<", ">", "<=", ">=", "!=", "AND", "OR", "||",
    ])
}

/// Scalar expressions: literals and columns, combined with operators, function
/// calls, `CASE`, `IN`, `BETWEEN`, `IS NULL`, `CAST` and scalar subqueries.
fn expr() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![literal(), ident()];
    leaf.prop_recursive(4, 32, 4, |inner| {
        prop_oneof![
            (inner.clone(), binary_op(), inner.clone())
                .prop_map(|(l, op, r)| format!("({l} {op} {r})")),
            inner.clone().prop_map(|e| format!("(NOT {e})")),
            inner.clone().prop_map(|e| format!("(-{e})")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("COALESCE({a}, {b})")),
            inner.clone().prop_map(|e| format!("ABS({e})")),
            inner.clone().prop_map(|e| format!("CAST({e} AS STRING)")),
            inner.clone().prop_map(|e| format!("({e} IS NULL)")),
            (inner.clone(), inner.clone(), inner.clone())
                .prop_map(|(c, t, e)| format!("CASE WHEN {c} THEN {t} ELSE {e} END")),
            (inner.clone(), inner.clone(), inner.clone())
                .prop_map(|(v, lo, hi)| format!("({v} BETWEEN {lo} AND {hi})")),
            (inner.clone(), inner.clone(), inner.clone())
                .prop_map(|(v, a, b)| format!("({v} IN ({a}, {b}))")),
            (inner, ident()).prop_map(|(e, t)| format!("(SELECT {e} FROM {t} LIMIT 1)")),
        ]
    })
}

fn join_kind() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "JOIN",
        "INNER JOIN",
        "LEFT JOIN",
        "RIGHT JOIN",
        "FULL JOIN",
    ])
}

/// `ON <expr>` or `USING (<col>)`: every join except `CROSS JOIN` needs one.
fn join_condition() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => expr().prop_map(|e| format!("ON {e}")),
        1 => ident().prop_map(|c| format!("USING ({c})")),
    ]
}

/// A join that is the right operand of another one. Its own condition comes
/// last, so the enclosing join's follows it: `b FULL JOIN c ON x` placed after
/// `a JOIN` yields `a JOIN b FULL JOIN c ON x ON y`. Nested up to three deep,
/// and sometimes parenthesized.
fn right_nested_join() -> impl Strategy<Value = String> {
    let base = (
        table_ref_flat(),
        join_kind(),
        table_ref_flat(),
        join_condition(),
    )
        .prop_map(|(l, kind, r, cond)| format!("{l} {kind} {r} {cond}"));
    let chain = base.prop_recursive(2, 6, 1, |inner| {
        (table_ref_flat(), join_kind(), inner, join_condition())
            .prop_map(|(l, kind, r, cond)| format!("{l} {kind} {r} {cond}"))
    });
    prop_oneof![chain.clone(), chain.prop_map(|j| format!("({j})"))]
}

fn table_ref() -> impl Strategy<Value = String> {
    let base = (ident(), prop::option::of(ident())).prop_map(|(t, alias)| match alias {
        Some(a) => format!("{t} AS {a}"),
        None => t,
    });
    base.prop_recursive(2, 8, 2, |inner| {
        prop_oneof![
            (
                inner.clone(),
                join_kind(),
                table_ref_flat(),
                join_condition()
            )
                .prop_map(|(l, kind, r, cond)| format!("{l} {kind} {r} {cond}")),
            (
                inner.clone(),
                join_kind(),
                right_nested_join(),
                join_condition()
            )
                .prop_map(|(l, kind, r, cond)| format!("{l} {kind} {r} {cond}")),
            (inner, table_ref_flat()).prop_map(|(l, r)| format!("{l} CROSS JOIN {r}")),
            (select(), ident()).prop_map(|(s, alias)| format!("({s}) AS {alias}")),
        ]
    })
}

fn select() -> BoxedStrategy<String> {
    let flat = (
        prop::collection::vec(expr(), 1..4),
        table_ref_flat(),
        prop::option::of(expr()),
        prop::option::of(expr()),
        prop::option::of(0_u32..50),
    )
        .prop_map(|(cols, from, filter, order, limit)| {
            let mut sql = format!("SELECT {} FROM {from}", cols.join(", "));
            if let Some(w) = filter {
                write!(sql, " WHERE {w}").unwrap();
            }
            if let Some(o) = order {
                write!(sql, " ORDER BY {o}").unwrap();
            }
            if let Some(n) = limit {
                write!(sql, " LIMIT {n}").unwrap();
            }
            sql
        });
    // One level of nesting through `table_ref` (joins and derived tables) keeps
    // the generator finite while still reaching subqueries in FROM.
    let nested = (prop::collection::vec(expr(), 1..3), table_ref())
        .prop_map(|(cols, from)| format!("SELECT {} FROM {from}", cols.join(", ")));
    prop_oneof![3 => flat, 1 => nested].boxed()
}

/// A `FROM` item without nested queries, so `select` and `table_ref` do not
/// recurse into each other without bound.
fn table_ref_flat() -> impl Strategy<Value = String> {
    (ident(), prop::option::of(ident())).prop_map(|(t, alias)| match alias {
        Some(a) => format!("{t} AS {a}"),
        None => t,
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn generated_expressions_format_idempotently(e in expr()) {
        let sql = format!("SELECT {e}");
        // The grammar only builds valid SQL, so a rejection is a generator bug.
        prop_assert_eq!(check_format_invariants(&sql), Ok(true));
    }

    #[test]
    fn generated_selects_with_joins_and_subqueries_format_idempotently(sql in select()) {
        // The grammar only builds valid SQL, so a rejection is a generator bug.
        prop_assert_eq!(check_format_invariants(&sql), Ok(true));
    }
}
