//! Boundary values of argument defaults and cardinality combinations that
//! `tests/analyzer.rs` leaves open. Each backend is driven through the same
//! assertions.
#![cfg(all(feature = "native-ffi", feature = "wasmtime"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use googlesql::{
    ArgumentCardinality, ArgumentOptions, ArgumentType, Catalog, ColumnType, DefaultValue, Error,
    FunctionDef, LiteralValue, Module, ResolvedNode, SignatureDef,
};

fn backends() -> Vec<(&'static str, Module)> {
    vec![
        ("wasmtime", Module::new().expect("wasmtime module")),
        ("native-ffi", Module::new_native_ffi().expect("ffi module")),
    ]
}

fn default_catalog(ty: impl Into<ArgumentType>, default: DefaultValue) -> Catalog {
    Catalog {
        functions: vec![
            FunctionDef::new("nd").with_signature(
                SignatureDef::new([ty], ColumnType::Int64)
                    .with_cardinalities([ArgumentCardinality::Optional])
                    .with_argument_options([ArgumentOptions {
                        name: Some("y".to_owned()),
                        default: Some(default),
                        ..ArgumentOptions::default()
                    }]),
            ),
        ],
        ..Catalog::default()
    }
}

fn call_literals(module: &mut Module, sql: &str, catalog: &Catalog) -> Vec<LiteralValue> {
    fn find(node: &ResolvedNode) -> Option<&ResolvedNode> {
        if node.kind() == "ResolvedFunctionCall" {
            return Some(node);
        }
        node.children().iter().find_map(find)
    }
    let tree = module.resolved_tree_in(sql, catalog).unwrap().unwrap();
    find(&tree)
        .unwrap()
        .children()
        .iter()
        .filter_map(|argument| argument.literal_value().cloned())
        .collect()
}

#[test]
fn int64_default_survives_the_extremes() {
    for (name, mut module) in backends() {
        for v in [i64::MIN, -1, 0, i64::MAX] {
            let catalog = default_catalog(ColumnType::Int64, DefaultValue::Int64(v));
            assert_eq!(
                call_literals(&mut module, "SELECT nd()", &catalog),
                [LiteralValue::Int64(v)],
                "{name}: {v}"
            );
        }
    }
}

#[test]
fn double_default_keeps_sign_of_zero_and_infinities() {
    for (name, mut module) in backends() {
        for v in [
            0.0_f64,
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            f64::MIN_POSITIVE,
        ] {
            let catalog = default_catalog(ColumnType::Float64, DefaultValue::Double(v));
            let got = call_literals(&mut module, "SELECT nd()", &catalog);
            let [LiteralValue::Double(g)] = got.as_slice() else {
                panic!("{name}: {v}: unexpected {got:?}");
            };
            assert_eq!(g.to_bits(), v.to_bits(), "{name}: {v}");
        }
    }
}

#[test]
fn empty_bytes_default_is_a_value_not_an_absent_default() {
    for (name, mut module) in backends() {
        let catalog = default_catalog(ColumnType::Bytes, DefaultValue::Bytes(Vec::new()));
        assert_eq!(
            call_literals(&mut module, "SELECT nd()", &catalog),
            [LiteralValue::Bytes(Vec::new())],
            "{name}"
        );
    }
}

#[test]
fn empty_string_default_is_accepted_by_the_analyzer() {
    // The resolved tree of an empty string literal cannot be read yet (issue
    // #256), so only acceptance is observable here: the omitted argument must
    // resolve rather than be reported as missing.
    for (name, mut module) in backends() {
        let catalog = default_catalog(ColumnType::String, DefaultValue::String(String::new()));
        let result = module.analyze_statement_in("SELECT nd()", &catalog);
        assert!(result.is_ok(), "{name}: {result:?}");
    }
}

#[test]
fn timestamp_default_nanos_boundary() {
    for (name, mut module) in backends() {
        let ok = default_catalog(
            ColumnType::Timestamp,
            DefaultValue::Timestamp {
                seconds: 0,
                nanos: 999_999_999,
            },
        );
        assert!(
            module.analyze_statement_in("SELECT nd()", &ok).is_ok(),
            "{name}"
        );
        for nanos in [1_000_000_000, -1] {
            let bad = default_catalog(
                ColumnType::Timestamp,
                DefaultValue::Timestamp { seconds: 0, nanos },
            );
            let result = module.analyze_statement_in("SELECT nd()", &bad);
            assert!(
                matches!(&result, Err(Error::GoogleSql(e)) if e.message().contains("nanos")),
                "{name}: nanos {nanos}: {result:?}"
            );
        }
    }
}

#[test]
fn malformed_numeric_defaults_are_rejected_without_poisoning_the_module() {
    for (name, mut module) in backends() {
        for text in ["", ".", "-", "+", "1e5", "1.2.3", " 1", "abc"] {
            let catalog = default_catalog(ColumnType::Numeric, DefaultValue::Numeric(text.into()));
            let result = module.analyze_statement_in("SELECT nd()", &catalog);
            assert!(result.is_err(), "{name}: {text:?} accepted: {result:?}");
        }
        assert!(module.analyze_statement("SELECT 1").is_ok(), "{name}");
    }
}

fn cardinality_result(
    module: &mut Module,
    cardinalities: &[ArgumentCardinality],
    sql: &str,
) -> Result<(), Error> {
    let arguments = vec![ColumnType::Int64; cardinalities.len()];
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("f").with_signature(
                SignatureDef::new(arguments, ColumnType::Int64)
                    .with_cardinalities(cardinalities.to_vec()),
            ),
        ],
        ..Catalog::default()
    };
    module.analyze_statement_in(sql, &catalog).map(drop)
}

use ArgumentCardinality::{Optional as Opt, Repeated as Rep, Required as Req};

fn accepts(module: &mut Module, cardinalities: &[ArgumentCardinality], arity: usize) -> bool {
    let args = vec!["1"; arity].join(", ");
    cardinality_result(module, cardinalities, &format!("SELECT f({args})")).is_ok()
}

#[test]
fn optional_must_come_last_and_cannot_follow_a_repeated_argument() {
    // GoogleSQL rejects these signatures when it registers them, so no call
    // arity can rescue them.
    for (name, mut module) in backends() {
        for combo in [[Opt, Rep].as_slice(), &[Rep, Opt], &[Req, Opt, Rep]] {
            for arity in 0..=4 {
                assert!(
                    !accepts(&mut module, combo, arity),
                    "{name}: {combo:?} accepted {arity} arguments"
                );
            }
        }
        let err = cardinality_result(&mut module, &[Opt, Rep], "SELECT f(1)").unwrap_err();
        assert!(
            matches!(&err, Error::GoogleSql(e) if e.message().contains("must be at the end")),
            "{name}: {err:?}"
        );
        let err = cardinality_result(&mut module, &[Rep, Opt], "SELECT f(1)").unwrap_err();
        assert!(
            matches!(&err, Error::GoogleSql(e) if e.message().contains("repeated arguments")),
            "{name}: {err:?}"
        );
    }
}

#[test]
fn repeated_arguments_form_a_group_that_repeats_together() {
    // Two repeated arguments consume the call in pairs.
    for (name, mut module) in backends() {
        for (arity, expected) in [(0, true), (1, false), (2, true), (3, false), (4, true)] {
            assert_eq!(
                accepts(&mut module, &[Rep, Rep], arity),
                expected,
                "{name}: [Repeated, Repeated] with {arity} arguments"
            );
        }
    }
}

#[test]
fn required_arguments_around_a_repeated_one_are_always_filled() {
    for (name, mut module) in backends() {
        for (arity, expected) in [(0, false), (1, true), (2, true), (5, true)] {
            assert_eq!(
                accepts(&mut module, &[Rep, Req], arity),
                expected,
                "{name}: [Repeated, Required] with {arity} arguments"
            );
        }
        for (arity, expected) in [(0, false), (1, false), (2, true), (3, true), (6, true)] {
            assert_eq!(
                accepts(&mut module, &[Req, Rep, Req], arity),
                expected,
                "{name}: [Required, Repeated, Required] with {arity} arguments"
            );
        }
    }
}

#[test]
fn trailing_optionals_accept_any_prefix_but_no_extra_arguments() {
    for (name, mut module) in backends() {
        for (arity, expected) in [(0, true), (1, true), (2, true), (3, false)] {
            assert_eq!(
                accepts(&mut module, &[Opt, Opt], arity),
                expected,
                "{name}: [Optional, Optional] with {arity} arguments"
            );
        }
    }
}
