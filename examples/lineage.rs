//! Table- and column-level lineage for a query.
//!
//! The catalog is declared on the command line with `--table name=col:TYPE,...`
//! (repeatable); the query comes from the files given or stdin. Prints the
//! columns read from each table, then where each output column comes from.
//!
//! Run with:
//! `echo 'SELECT id, UPPER(name) AS shout FROM users' |
//!   cargo run --example lineage -- --table users=id:INT64,name:STRING`
//!
//! Output-column attribution is best effort: it follows the expressions that
//! compute each output column, falling back to the single table read that has a
//! column of that name; a column renamed inside a subquery is reported as
//! untraced. Each input is analyzed as a single statement. Exit status: 0 ok, 2 error.

#[path = "common/mod.rs"]
mod common;

use googlesql::{AstNode, ColumnDef, ColumnType, Module, ResolvedNode, TableDef};
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("lineage: {message}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let mut tables = Vec::new();
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--table" {
            let spec = args.next().ok_or("--table needs name=col:TYPE,...")?;
            tables.push(parse_table(&spec)?);
        } else if arg.starts_with("--") {
            return Err(format!(
                "unknown flag {arg} (usage: lineage [--table name=col:TYPE,...] [FILE...])"
            ));
        } else {
            paths.push(arg);
        }
    }

    let mut module = Module::new().map_err(|e| e.to_string())?;
    for (name, sql) in common::read_inputs(&paths)? {
        report(&mut module, &tables, &sql).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

fn report(module: &mut Module, tables: &[TableDef], sql: &str) -> Result<(), googlesql::Error> {
    println!("Tables read:");
    let read = module.referenced_tables(sql, tables)?;
    for table in &read {
        println!("  {}: {}", table.name(), table.columns().join(", "));
    }

    let outputs = module.analyze_output_columns(sql, tables)?;
    // An aliased item may be a rename the resolved tree cannot trace back, so it
    // must not fall back to a same-named catalog column.
    let mut aliases = BTreeSet::new();
    collect_aliases(module.parse_statement(sql)?.root(), &mut aliases);
    let mut sources = BTreeMap::new();
    if let Some(root) = module.resolved_tree(sql, tables)? {
        collect_sources(&root, tables, &mut sources);
    }
    println!("Output columns:");
    for col in &outputs {
        let from = sources.get(col.name()).map_or_else(
            || {
                if aliases.contains(col.name()) {
                    "(untraced)".to_string()
                } else {
                    passthrough_source(&read, col.name())
                }
            },
            |set| {
                if set.is_empty() {
                    "(no source columns)".to_string()
                } else {
                    set.iter().cloned().collect::<Vec<_>>().join(", ")
                }
            },
        );
        println!("  {} <- {from}", col.name());
    }
    Ok(())
}

/// Collects the aliases given to select-list items.
fn collect_aliases(node: &AstNode, out: &mut BTreeSet<String>) {
    if node.kind() == "ASTSelectColumn" {
        for alias in node.children().iter().filter(|c| c.kind() == "ASTAlias") {
            out.extend(
                alias
                    .children()
                    .iter()
                    .filter_map(AstNode::identifier)
                    .map(str::to_string),
            );
        }
    }
    for child in node.children() {
        collect_aliases(child, out);
    }
}

/// Attributes a pass-through output column (`SELECT id`), which the resolved tree
/// does not reference, to the one table read that has a column of that name.
fn passthrough_source(read: &[googlesql::TableRef], name: &str) -> String {
    let mut owners = read
        .iter()
        .filter(|t| t.columns().iter().any(|c| c == name))
        .map(googlesql::TableRef::name);
    match (owners.next(), owners.next()) {
        (Some(table), None) => format!("{table}.{name}"),
        _ => "(untraced)".to_string(),
    }
}

/// Maps each computed column's name to the `table.column` sources it reads.
///
fn collect_sources(
    node: &ResolvedNode,
    tables: &[TableDef],
    out: &mut BTreeMap<String, BTreeSet<String>>,
) {
    if let Some(name) = node.computed_column_name() {
        let mut refs = BTreeSet::new();
        collect_refs(node, tables, &mut refs);
        out.entry(name.to_string()).or_default().extend(refs);
    }
    for child in node.children() {
        collect_sources(child, tables, out);
    }
}

fn collect_refs(node: &ResolvedNode, tables: &[TableDef], out: &mut BTreeSet<String>) {
    if let Some(col) = node.column_ref()
        && is_catalog_table(tables, col.table())
    {
        out.insert(format!("{}.{}", col.table(), col.name()));
    }
    for child in node.children() {
        collect_refs(child, tables, out);
    }
}

/// Whether `name` is a table from the catalog (rather than a synthetic scan name like `$query`).
fn is_catalog_table(tables: &[TableDef], name: &str) -> bool {
    tables.iter().any(|t| t.name == name)
}

/// Parses `name=col:TYPE,col:TYPE`.
fn parse_table(spec: &str) -> Result<TableDef, String> {
    let (name, cols) = spec
        .split_once('=')
        .ok_or_else(|| format!("bad --table {spec:?}: expected name=col:TYPE,..."))?;
    let columns = cols
        .split(',')
        .map(|c| {
            let (col, ty) = c
                .split_once(':')
                .ok_or_else(|| format!("bad column {c:?}: expected col:TYPE"))?;
            Ok(ColumnDef {
                name: col.trim().to_string(),
                ty: parse_type(ty.trim())?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(TableDef {
        name: name.trim().to_string(),
        columns,
    })
}

fn parse_type(ty: &str) -> Result<ColumnType, String> {
    Ok(match ty.to_ascii_uppercase().as_str() {
        "INT64" => ColumnType::Int64,
        "STRING" => ColumnType::String,
        "BOOL" => ColumnType::Bool,
        "FLOAT64" => ColumnType::Float64,
        "BYTES" => ColumnType::Bytes,
        "DATE" => ColumnType::Date,
        "DATETIME" => ColumnType::Datetime,
        "TIME" => ColumnType::Time,
        "TIMESTAMP" => ColumnType::Timestamp,
        "NUMERIC" => ColumnType::Numeric,
        "JSON" => ColumnType::Json,
        other => return Err(format!("unsupported column type {other}")),
    })
}
