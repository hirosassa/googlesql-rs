//! Regression: the default maximum language feature set must survive repeated
//! parses/analyses on one `Module`, on every backend.
//!
//! Built only with both `native-ffi` and `wasmtime` so each backend is driven
//! through the same assertions; run with `--features wasmtime,native-ffi`.
#![cfg(all(feature = "native-ffi", feature = "wasmtime"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed setup step should surface as a panic"
)]

use googlesql::{LanguageFeature, LanguageVersion, Module};

/// Gated behind the pipe-syntax feature.
const PIPE: &str = "FROM t |> WHERE x > 1";
/// Right-nested JOIN (consecutive `ON`), gated behind a language feature.
const NESTED_JOIN: &str = "SELECT 1 FROM a JOIN b JOIN c ON x ON y";

fn backends() -> Vec<(&'static str, Module)> {
    vec![
        ("wasmtime", Module::new().expect("wasmtime module")),
        ("native-ffi", Module::new_native_ffi().expect("ffi module")),
    ]
}

#[test]
fn parse_statement_keeps_features_across_calls() {
    for (name, mut m) in backends() {
        for round in 0..3 {
            m.parse_statement(PIPE)
                .unwrap_or_else(|e| panic!("{name} round {round} pipe: {e}"));
            m.parse_statement(NESTED_JOIN)
                .unwrap_or_else(|e| panic!("{name} round {round} nested join: {e}"));
        }
    }
}

#[test]
fn parse_statement_survives_interleaved_entries() {
    for (name, mut m) in backends() {
        m.parse_statement(PIPE).unwrap();
        m.parse_expression("1 + 2").unwrap();
        m.format_sql(PIPE).unwrap();
        m.parse_statement(NESTED_JOIN)
            .unwrap_or_else(|e| panic!("{name} after expression/format: {e}"));
        m.parse_statement(PIPE)
            .unwrap_or_else(|e| panic!("{name} pipe again: {e}"));
    }
}

#[test]
fn script_entries_keep_features_across_calls() {
    for (name, mut m) in backends() {
        for round in 0..3 {
            m.parse_script(PIPE)
                .unwrap_or_else(|e| panic!("{name} {round} parse_script: {e}"));
            m.parse_statements(PIPE)
                .unwrap_or_else(|e| panic!("{name} {round} parse_statements: {e}"));
            let r = m
                .parse_script_statements(NESTED_JOIN)
                .unwrap_or_else(|e| panic!("{name} {round} parse_script_statements: {e}"));
            assert!(r.error().is_none(), "{name} {round}: {:?}", r.error());
        }
    }
}

#[test]
fn parse_expression_keeps_working_after_parses() {
    for (name, mut m) in backends() {
        m.parse_statement(PIPE).unwrap();
        m.parse_statement(PIPE).unwrap();
        m.parse_expression("1 + 2")
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn analyze_keeps_features_across_calls() {
    let sql = "SELECT a FROM (SELECT 1 AS a, 2 AS b) \
         QUALIFY ROW_NUMBER() OVER (ORDER BY b) = 1";
    for (name, mut m) in backends() {
        for round in 0..3 {
            m.analyze_statement(sql)
                .unwrap_or_else(|e| panic!("{name} {round} qualify: {e}"));
            m.analyze_statement("FROM (SELECT 1 AS x) |> WHERE x > 0")
                .unwrap_or_else(|e| panic!("{name} {round} pipe: {e}"));
            m.parse_statement(PIPE).unwrap();
            m.parse_statement(NESTED_JOIN)
                .unwrap_or_else(|e| panic!("{name} {round} nested join: {e}"));
        }
    }
}

/// Baseline: the feature is available on a fresh module, so the failures above
/// are degradation rather than a missing feature.
#[test]
fn nested_join_parses_on_fresh_module() {
    for (name, mut m) in backends() {
        m.parse_statement(NESTED_JOIN)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn analyze_alone_keeps_features_across_calls() {
    for (name, mut m) in backends() {
        for round in 0..4 {
            m.analyze_statement("FROM (SELECT 1 AS x) |> WHERE x > 0")
                .unwrap_or_else(|e| panic!("{name} {round} pipe: {e}"));
            m.analyze_statement("SELECT 1 FROM (SELECT 1 AS x) a JOIN (SELECT 1 AS y) b JOIN (SELECT 1 AS z) c ON TRUE ON TRUE")
                .unwrap_or_else(|e| panic!("{name} {round} nested join: {e}"));
        }
    }
}

#[test]
fn analyze_after_parse_keeps_features() {
    for (name, mut m) in backends() {
        m.parse_statement(PIPE).unwrap();
        m.parse_statement(PIPE).unwrap();
        m.analyze_statement("FROM (SELECT 1 AS x) |> WHERE x > 0")
            .unwrap_or_else(|e| panic!("{name} pipe after parse: {e}"));
    }
}

/// `QUALIFY` is a feature-dependent reserved word, so a column named `qualify`
/// (as `format_sql` renders it) must reparse at any point in a module's life,
/// not only before the first parse.
#[test]
fn qualify_identifier_reparses_after_other_parses() {
    for (name, mut m) in backends() {
        let formatted = m
            .format_sql("SELECT `qualify` FROM t")
            .unwrap_or_else(|e| panic!("{name} format: {e}"));
        m.parse_statement(PIPE).unwrap();
        m.parse_statement(&formatted)
            .unwrap_or_else(|e| panic!("{name} reparse {formatted:?}: {e}"));
    }
}

/// The re-apply must honor every configured mode, not only the default Maximum
/// set: a disabled feature stays disabled and a minimal set stays minimal across
/// repeated parses, while the enabled ones keep working.
#[test]
fn configured_modes_survive_repeated_parses() {
    for (name, mut m) in backends() {
        m.disable_language_features(&[LanguageFeature::Tablesample]);
        for round in 0..3 {
            m.parse_statement(PIPE)
                .unwrap_or_else(|e| panic!("{name} {round} pipe: {e}"));
            m.analyze_statement("SELECT 1 FROM (SELECT 1 AS x) TABLESAMPLE BERNOULLI (10 PERCENT)")
                .expect_err("TABLESAMPLE stays disabled");
        }
    }
    for (name, mut m) in backends() {
        m.enable_only_language_features(&[LanguageFeature::AnalyticFunctions]);
        for round in 0..3 {
            m.analyze_statement("SELECT ROW_NUMBER() OVER () FROM (SELECT 1 AS x)")
                .unwrap_or_else(|e| panic!("{name} {round} analytic: {e}"));
            m.parse_statement("SELECT 1").unwrap();
        }
    }
    for (name, mut m) in backends() {
        m.set_language_version(LanguageVersion::V1_0);
        for round in 0..3 {
            m.parse_statement("SELECT 1")
                .unwrap_or_else(|e| panic!("{name} {round} v1_0: {e}"));
            m.analyze_statement("SELECT 1")
                .unwrap_or_else(|e| panic!("{name} {round} v1_0 analyze: {e}"));
        }
    }
}

/// Reservable-keyword overrides used to force a fresh handle per parse; they must
/// now persist on the one re-applied handle.
#[test]
fn keyword_overrides_survive_repeated_parses() {
    for (name, mut m) in backends() {
        m.enable_reservable_keyword("QUALIFY", true);
        for round in 0..3 {
            m.parse_statement("SELECT 1")
                .unwrap_or_else(|e| panic!("{name} {round}: {e}"));
            m.parse_statement("SELECT qualify FROM t")
                .expect_err("QUALIFY stays reserved");
            m.analyze_statement("SELECT qualify FROM (SELECT 1 AS qualify)")
                .expect_err("QUALIFY stays reserved for analysis");
        }
    }
}
