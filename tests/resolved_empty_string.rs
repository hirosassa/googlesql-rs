//! Resolved-tree reads of empty strings. proto3 omits an empty string field, so the
//! wasm/native RPC responses carry no field at all for `''`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test code"
)]

use googlesql::{
    ArgumentCardinality, ArgumentOptions, Catalog, ColumnType, DefaultValue, FunctionDef,
    LiteralValue, Module, ResolvedNode, SignatureDef,
};

fn find_kind<'a>(node: &'a ResolvedNode, kind: &str) -> Option<&'a ResolvedNode> {
    if node.kind() == kind {
        return Some(node);
    }
    node.children()
        .iter()
        .find_map(|child| find_kind(child, kind))
}

#[test]
fn empty_string_literal_resolves_to_an_empty_string() {
    let mut module = Module::new().unwrap();

    let root = module.resolved_tree("SELECT ''", &[]).unwrap().unwrap();

    let literal = find_kind(&root, "ResolvedLiteral").unwrap();
    assert_eq!(
        literal.literal_value(),
        Some(&LiteralValue::String(String::new()))
    );
}

#[test]
fn empty_string_default_argument_resolves_to_an_empty_string() {
    let mut module = Module::new().unwrap();
    let catalog = Catalog {
        functions: vec![
            FunctionDef::new("nd").with_signature(
                SignatureDef::new([ColumnType::String, ColumnType::String], ColumnType::Int64)
                    .with_cardinalities([
                        ArgumentCardinality::Required,
                        ArgumentCardinality::Optional,
                    ])
                    .with_argument_options([
                        ArgumentOptions::default(),
                        ArgumentOptions {
                            default: Some(DefaultValue::String(String::new())),
                            ..ArgumentOptions::default()
                        },
                    ]),
            ),
        ],
        ..Catalog::default()
    };

    let root = module
        .resolved_tree_in("SELECT nd('a')", &catalog)
        .unwrap()
        .unwrap();

    let call = find_kind(&root, "ResolvedFunctionCall").unwrap();
    let literals: Vec<_> = call
        .children()
        .iter()
        .filter_map(|argument| argument.literal_value().cloned())
        .collect();
    assert_eq!(
        literals,
        [
            LiteralValue::String("a".to_owned()),
            LiteralValue::String(String::new())
        ]
    );
}
