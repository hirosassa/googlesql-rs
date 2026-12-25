//! End-to-end tests for typed AST access.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    reason = "test code"
)]

use googlesql::{AstNode, Module};

/// Recursively searches the node tree for a node whose kind contains `want`.
fn contains_kind(node: &AstNode, want: &str) -> bool {
    if node.kind().contains(want) {
        return true;
    }
    node.children().iter().any(|c| contains_kind(c, want))
}

/// Collects every node of an exact `kind` into `out` in preorder.
fn collect_kind<'a>(node: &'a AstNode, kind: &str, out: &mut Vec<&'a AstNode>) {
    if node.kind() == kind {
        out.push(node);
    }
    for child in node.children() {
        collect_kind(child, kind, out);
    }
}

#[test]
fn builds_typed_ast_tree() {
    let mut module = Module::new().unwrap();
    let sql = "SELECT 1";
    let parsed = module.parse_statement(sql).unwrap();
    let root = parsed.root();

    assert!(!root.kind().is_empty(), "root kind: {:?}", root.kind());
    assert!(!root.children().is_empty(), "root must have child nodes");
    assert!(
        contains_kind(root, "Query") || contains_kind(root, "Select"),
        "AST must contain a Query/Select-family node"
    );
}

#[test]
fn identifier_node_exposes_its_unquoted_name() {
    let mut module = Module::new().unwrap();
    // The backtick-quoted identifier's source text includes the backticks,
    // but identifier() returns the canonical unquoted name.
    let sql = "SELECT `my col` FROM t";
    let parsed = module.parse_statement(sql).unwrap();
    let root = parsed.root();

    let mut idents = Vec::new();
    collect_kind(root, "ASTIdentifier", &mut idents);
    let names: Vec<_> = idents.iter().filter_map(|n| n.identifier()).collect();
    assert!(names.contains(&"my col"), "identifiers: {names:?}");
    assert!(names.contains(&"t"), "identifiers: {names:?}");

    // A non-identifier node (the root statement) carries no identifier value.
    assert_eq!(root.identifier(), None, "non-identifier node has no name");
}

#[test]
fn binary_expression_node_exposes_its_operator() {
    use googlesql::BinaryOp;
    let mut module = Module::new().unwrap();

    // `NOT LIKE` shares the LIKE operator token but sets the negation flag,
    // so the operator alone cannot distinguish it from a plain `LIKE`.
    let parsed = module.parse_expression("a NOT LIKE b").unwrap();
    let mut bins = Vec::new();
    collect_kind(parsed.root(), "ASTBinaryExpression", &mut bins);
    let op = bins[0]
        .binary_operator()
        .expect("binary expression exposes its operator");
    assert_eq!(op.operator(), BinaryOp::Like);
    assert!(op.is_negated(), "NOT LIKE must report negation");

    // A plain arithmetic operator reports no negation.
    let parsed = module.parse_expression("a + b").unwrap();
    let root = parsed.root();
    assert_eq!(root.kind(), "ASTBinaryExpression");
    let op = root.binary_operator().unwrap();
    assert_eq!(op.operator(), BinaryOp::Plus);
    assert!(!op.is_negated());

    // The operand nodes are not binary expressions and carry no operator.
    assert!(
        root.children()
            .iter()
            .all(|c| c.binary_operator().is_none()),
        "operands are not binary expressions"
    );
}

#[test]
fn unary_expression_node_exposes_its_operator() {
    use googlesql::UnaryOp;
    let mut module = Module::new().unwrap();

    let parsed = module.parse_expression("NOT x").unwrap();
    let root = parsed.root();
    assert_eq!(root.kind(), "ASTUnaryExpression");
    assert_eq!(root.unary_operator(), Some(UnaryOp::Not));

    // `~` is bitwise NOT, distinct from logical `NOT`.
    let parsed = module.parse_expression("~x").unwrap();
    assert_eq!(parsed.root().unary_operator(), Some(UnaryOp::BitwiseNot));

    // A binary expression is not unary and carries no unary operator.
    let parsed = module.parse_expression("a + b").unwrap();
    assert_eq!(parsed.root().unary_operator(), None);
}

/// proto3 omits an empty string field, so the guest sends nothing for `''` and
/// `b''`; that must read back as an empty value, not a protocol error.
#[test]
fn empty_string_and_bytes_literals_parse() {
    use googlesql::Literal;
    let mut module = Module::new().unwrap();

    let parsed = module.parse_expression("''").unwrap();
    assert_eq!(
        parsed.root().literal(),
        Some(&Literal::String(String::new()))
    );
    let parsed = module.parse_expression("b''").unwrap();
    assert_eq!(parsed.root().literal(), Some(&Literal::Bytes(Vec::new())));

    // The statement entry points walk the same nodes.
    module.parse_statement("SELECT '', b''").unwrap();
}

#[test]
fn literal_nodes_expose_their_typed_values() {
    use googlesql::Literal;
    let mut module = Module::new().unwrap();

    // A string literal is decoded: quotes stripped and escapes resolved, so the
    // value differs from the raw source text `'a\tb'`.
    let parsed = module.parse_expression(r"'a\tb'").unwrap();
    assert_eq!(
        parsed.root().literal(),
        Some(&Literal::String("a\tb".to_string()))
    );

    // Integer and float literals expose their source image.
    let parsed = module.parse_expression("42").unwrap();
    assert_eq!(
        parsed.root().literal(),
        Some(&Literal::Int("42".to_string()))
    );
    let parsed = module.parse_expression("3.5").unwrap();
    assert_eq!(
        parsed.root().literal(),
        Some(&Literal::Float("3.5".to_string()))
    );

    // Boolean and NULL literals.
    let parsed = module.parse_expression("TRUE").unwrap();
    assert_eq!(parsed.root().literal(), Some(&Literal::Bool(true)));
    let parsed = module.parse_expression("NULL").unwrap();
    assert_eq!(parsed.root().literal(), Some(&Literal::Null));

    // A bytes literal decodes to its raw bytes, escapes resolved.
    let parsed = module.parse_expression(r"b'\x00\xff'").unwrap();
    assert_eq!(
        parsed.root().literal(),
        Some(&Literal::Bytes(vec![0x00, 0xff]))
    );

    // A non-literal node carries no literal value.
    let parsed = module.parse_expression("a + b").unwrap();
    assert_eq!(parsed.root().literal(), None);
}

/// Parses `expr` and returns the root's binary operator, which must be a binary expression.
fn root_binary_operator(module: &mut Module, expr: &str) -> googlesql::BinaryOperator {
    let parsed = module.parse_expression(expr).unwrap();
    assert_eq!(parsed.root().kind(), "ASTBinaryExpression", "{expr}");
    parsed.root().binary_operator().unwrap()
}

// The wire value -> variant table is hand-written, so a shifted or swapped
// entry would silently report the wrong operator; pin every reachable token.
#[test]
fn every_binary_operator_token_maps_to_its_variant() {
    use googlesql::BinaryOp::{
        BitwiseAnd, BitwiseOr, BitwiseXor, Divide, Eq, Ge, Gt, Is, Le, Like, Lt, Minus, Multiply,
        Ne, Ne2, Plus,
    };
    let cases = [
        ("a LIKE b", Like, false),
        ("a = b", Eq, false),
        ("a != b", Ne, false),
        ("a <> b", Ne2, false),
        ("a > b", Gt, false),
        ("a < b", Lt, false),
        ("a >= b", Ge, false),
        ("a <= b", Le, false),
        ("a | b", BitwiseOr, false),
        ("a ^ b", BitwiseXor, false),
        ("a & b", BitwiseAnd, false),
        ("a + b", Plus, false),
        ("a - b", Minus, false),
        ("a * b", Multiply, false),
        ("a / b", Divide, false),
    ];
    let mut module = Module::new().unwrap();
    for (expr, op, negated) in cases {
        let got = root_binary_operator(&mut module, expr);
        assert_eq!(got.operator(), op, "{expr}");
        assert_eq!(got.is_negated(), negated, "{expr}");
    }

    // googlesql.wasm v0.5.0 parses `||` into its own `ASTConcatExpr` node (n-ary,
    // no operator token), so it no longer reaches the binary-operator table.
    let parsed = module.parse_expression("a || b").unwrap();
    assert_eq!(parsed.root().kind(), "ASTConcatExpr");
    assert_eq!(parsed.root().binary_operator(), None);

    // `IS [NOT] <literal>` is parsed as a binary IS; only NOT sets the flag.
    let got = root_binary_operator(&mut module, "a IS NOT TRUE");
    assert_eq!((got.operator(), got.is_negated()), (Is, true));
    let got = root_binary_operator(&mut module, "a IS TRUE");
    assert_eq!((got.operator(), got.is_negated()), (Is, false));
}

#[test]
fn byte_range_slices_back_to_the_node_source_text() {
    let mut module = Module::new().unwrap();
    let sql = "SELECT  alpha,\n  beta + 1 FROM tbl";
    let parsed = module.parse_statement(sql).unwrap();

    let mut texts = Vec::new();
    collect_texts(parsed.root(), sql, &mut texts);

    // Offsets are byte offsets into the original text, across whitespace and a
    // newline, so they must reproduce each token exactly.
    for expected in ["alpha", "beta + 1", "tbl"] {
        assert!(
            texts.iter().any(|t| t == expected),
            "no node spans {expected:?}; spans: {texts:?}"
        );
    }
}

fn collect_texts(node: &googlesql::AstNode, sql: &str, out: &mut Vec<String>) {
    // `text` is `byte_range` applied to the original SQL; a node without a
    // range has no text either.
    assert_eq!(node.text(sql).is_some(), node.byte_range().is_some());
    if let Some(text) = node.text(sql) {
        out.push(text.to_owned());
    }
    for child in node.children() {
        collect_texts(child, sql, out);
    }
}

#[test]
fn every_unary_operator_token_maps_to_its_variant() {
    use googlesql::UnaryOp::{BitwiseNot, IsNotUnknown, IsUnknown, Minus, Not, Plus};
    let cases = [
        ("NOT x", Not),
        ("~x", BitwiseNot),
        ("-x", Minus),
        ("+x", Plus),
        ("x IS UNKNOWN", IsUnknown),
        ("x IS NOT UNKNOWN", IsNotUnknown),
    ];
    let mut module = Module::new().unwrap();
    for (expr, op) in cases {
        let parsed = module.parse_expression(expr).unwrap();
        assert_eq!(parsed.root().kind(), "ASTUnaryExpression", "{expr}");
        assert_eq!(parsed.root().unary_operator(), Some(op), "{expr}");
    }
}

#[test]
fn expression_subquery_node_exposes_its_modifier() {
    use googlesql::SubqueryModifier;
    let mut module = Module::new().unwrap();

    let cases = [
        ("(SELECT 1)", SubqueryModifier::Scalar),
        ("ARRAY(SELECT 1)", SubqueryModifier::Array),
        ("EXISTS(SELECT 1)", SubqueryModifier::Exists),
        // ORDER BY inside ARRAY is the case downstream validators care about.
        ("ARRAY(SELECT 1 ORDER BY 1)", SubqueryModifier::Array),
    ];
    for (expr, modifier) in cases {
        let parsed = module.parse_expression(expr).unwrap();
        assert_eq!(parsed.root().kind(), "ASTExpressionSubquery", "{expr}");
        assert_eq!(parsed.root().subquery_modifier(), Some(modifier), "{expr}");
    }

    // Non-subquery nodes (including the inner query) carry no modifier.
    let parsed = module.parse_expression("a + b").unwrap();
    assert_eq!(parsed.root().subquery_modifier(), None);
    let parsed = module.parse_expression("ARRAY(SELECT 1)").unwrap();
    assert!(
        parsed
            .root()
            .children()
            .iter()
            .all(|c| c.subquery_modifier().is_none()),
        "the inner query is not an expression subquery"
    );
}

#[test]
fn nested_expression_subqueries_each_report_their_modifier() {
    use googlesql::SubqueryModifier;
    let mut module = Module::new().unwrap();
    let parsed = module
        .parse_statement("SELECT ARRAY(SELECT (SELECT 1)) FROM t WHERE EXISTS(SELECT 1 FROM u)")
        .unwrap();
    let mut subqueries = Vec::new();
    collect_kind(parsed.root(), "ASTExpressionSubquery", &mut subqueries);
    let modifiers: Vec<_> = subqueries
        .iter()
        .map(|n| n.subquery_modifier().unwrap())
        .collect();
    assert_eq!(
        modifiers,
        [
            SubqueryModifier::Array,
            SubqueryModifier::Scalar,
            SubqueryModifier::Exists
        ]
    );
}
