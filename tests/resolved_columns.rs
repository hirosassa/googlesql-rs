//! The resolved tree reports the id of every column where it is produced, so a
//! `ResolvedColumnRef` can be traced back to its definition.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test code"
)]

use googlesql::{ColumnDef, ColumnType, Module, ResolvedNode, TableDef};

fn orders_table() -> TableDef {
    let column = |name: &str| ColumnDef {
        name: name.to_string(),
        ty: ColumnType::Int64,
    };
    TableDef {
        name: "orders".to_string(),
        columns: vec![column("order_id"), column("amount")],
    }
}

fn resolve(sql: &str) -> ResolvedNode {
    Module::new()
        .unwrap()
        .resolved_tree(sql, &[orders_table()])
        .unwrap()
        .unwrap()
}

/// Every node of `kind` in the tree, in pre-order.
fn find_all<'a>(node: &'a ResolvedNode, kind: &str) -> Vec<&'a ResolvedNode> {
    let mut found = Vec::new();
    if node.kind() == kind {
        found.push(node);
    }
    for child in node.children() {
        found.extend(find_all(child, kind));
    }
    found
}

fn ids(node: &ResolvedNode) -> Vec<i32> {
    node.column_list()
        .expect("a scan reports its columns")
        .iter()
        .map(googlesql::ColumnReference::id)
        .collect()
}

#[test]
fn join_condition_ids_belong_to_the_scans_that_produce_them() {
    let root = resolve(
        "WITH p AS (SELECT order_id FROM orders) \
         SELECT o.amount FROM orders o JOIN p ON p.order_id = o.order_id",
    );

    let join = find_all(&root, "ResolvedJoinScan")[0];
    let left = ids(&join.children()[0]);
    let right = ids(&join.children()[1]);
    assert_eq!(join.children()[1].kind(), "ResolvedWithRefScan");

    let refs: Vec<i32> = find_all(&join.children()[2], "ResolvedColumnRef")
        .iter()
        .map(|r| r.column_ref().unwrap().id())
        .collect();
    assert!(right.contains(&refs[0]), "{refs:?} vs {right:?}");
    assert!(left.contains(&refs[1]), "{refs:?} vs {left:?}");
}

#[test]
fn non_scan_nodes_have_no_column_list() {
    let root = resolve("SELECT amount FROM orders");

    assert!(root.column_list().is_none());
}

#[test]
fn computed_column_defines_the_column_its_scan_produces() {
    let root = resolve("SELECT SUM(amount) AS total FROM orders GROUP BY order_id");

    let aggregate = find_all(&root, "ResolvedAggregateScan")[0];
    let defined: Vec<i32> = find_all(aggregate, "ResolvedComputedColumn")
        .iter()
        .map(|c| c.column().expect("a computed column defines a column").id())
        .collect();

    assert_eq!(defined, ids(aggregate));
}

#[test]
fn output_column_points_at_the_column_the_query_produces() {
    let root = resolve("SELECT amount AS a, order_id FROM orders");

    let outputs = find_all(&root, "ResolvedOutputColumn");
    let names: Vec<&str> = outputs.iter().map(|o| o.output_name().unwrap()).collect();
    let columns: Vec<i32> = outputs.iter().map(|o| o.column().unwrap().id()).collect();

    assert_eq!(names, ["a", "order_id"]);
    assert_eq!(columns, ids(find_all(&root, "ResolvedProjectScan")[0]));
}

#[test]
fn analytic_call_reports_its_function() {
    let root = resolve(
        "SELECT order_id FROM orders WHERE TRUE \
         QUALIFY ROW_NUMBER() OVER (PARTITION BY order_id ORDER BY amount) = 1",
    );

    let call = find_all(&root, "ResolvedAnalyticFunctionCall")[0];

    assert_eq!(call.function_name(), Some("row_number"));
    assert_eq!(call.argument_count(), Some(0));
}

#[test]
fn analytic_call_reports_distinct() {
    let root = resolve(
        "SELECT COUNT(DISTINCT amount) OVER () AS d, COUNT(amount) OVER () AS c FROM orders",
    );

    let mut flags: Vec<Option<bool>> = find_all(&root, "ResolvedAnalyticFunctionCall")
        .iter()
        .map(|call| call.distinct())
        .collect();
    flags.sort();

    assert_eq!(flags, [Some(false), Some(true)]);
}
