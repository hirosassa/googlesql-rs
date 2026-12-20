//! A minimal SQL linter built on the parser's AST.
//!
//! Rules:
//! - `select-star`: `SELECT *` / `SELECT t.*` (not `COUNT(*)`, not `* EXCEPT (...)`).
//! - `dml-without-where`: `UPDATE` / `DELETE` with no `WHERE` clause.
//!
//! Reads the files given or stdin and prints `file:line:col: rule: message`.
//! It only parses, so no catalog is needed.
//!
//! Run with: `echo 'SELECT * FROM t' | cargo run --example lint`
//!
//! Exit status: 0 clean, 1 findings, 2 error.

#[path = "common/mod.rs"]
mod common;

use googlesql::{AstNode, Module};
use std::process::ExitCode;

struct Finding {
    offset: usize,
    rule: &'static str,
    message: &'static str,
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            eprintln!("lint: {message}");
            ExitCode::from(2)
        }
    }
}

/// Returns `Ok(true)` when no input produced a finding.
fn run() -> Result<bool, String> {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    let mut module = Module::new().map_err(|e| e.to_string())?;
    let mut clean = true;
    for (name, sql) in common::read_inputs(&paths)? {
        let parsed = module
            .parse_script_statements(&sql)
            .map_err(|e| format!("{name}: {e}"))?;
        let mut findings = Vec::new();
        for stmt in parsed.statements() {
            check(stmt.root(), &mut findings);
        }
        findings.sort_by_key(|f| f.offset);
        for f in &findings {
            let (line, col) = line_col(&sql, f.offset);
            println!("{name}:{line}:{col}: {}: {}", f.rule, f.message);
        }
        clean &= findings.is_empty();
        if let Some(err) = parsed.error() {
            return Err(format!("{name}: {err}"));
        }
    }
    Ok(clean)
}

fn check(node: &AstNode, findings: &mut Vec<Finding>) {
    match node.kind() {
        // Only a star that is the whole select item: `COUNT(*)` keeps its star
        // under an `ASTFunctionCall`, and `* EXCEPT (...)` is an
        // `ASTStarWithModifiers`, so neither matches.
        "ASTSelectColumn" => {
            for child in node.children() {
                if matches!(child.kind(), "ASTStar" | "ASTDotStar")
                    && let Some(range) = child.byte_range()
                {
                    findings.push(Finding {
                        offset: range.start,
                        rule: "select-star",
                        message: "list the columns you need instead of `*`",
                    });
                }
            }
        }
        "ASTDeleteStatement" | "ASTUpdateStatement" if !has_where(node) => {
            // The statement node has no byte range, so report at its target table.
            if let Some(start) = node
                .children()
                .iter()
                .find(|c| c.kind() == "ASTPathExpression")
                .and_then(AstNode::byte_range)
            {
                findings.push(Finding {
                    offset: start.start,
                    rule: "dml-without-where",
                    message: "UPDATE/DELETE without WHERE touches every row",
                });
            }
        }
        _ => {}
    }
    for child in node.children() {
        check(child, findings);
    }
}

/// Whether an `UPDATE`/`DELETE` has a `WHERE` expression: a child after the
/// target table that is not an alias, assignment list, `FROM`, or trailing clause.
/// The target is skipped by position because a bare-column `WHERE flag` has the
/// same node kind as the target.
fn has_where(node: &AstNode) -> bool {
    node.children()
        .iter()
        .skip_while(|c| c.kind() != "ASTPathExpression")
        .skip(1)
        .any(|c| {
            !matches!(
                c.kind(),
                "ASTAlias"
                    | "ASTWithOffset"
                    | "ASTAssertRowsModified"
                    | "ASTReturningClause"
                    | "ASTUpdateItemList"
                    | "ASTFromClause"
            )
        })
}

fn line_col(sql: &str, offset: usize) -> (usize, usize) {
    let before = sql.get(..offset).unwrap_or(sql);
    let line = before.matches('\n').count().saturating_add(1);
    let col = before
        .rsplit('\n')
        .next()
        .map_or(0, |l| l.chars().count())
        .saturating_add(1);
    (line, col)
}
