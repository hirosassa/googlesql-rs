//! A `gofmt`-style SQL formatter built on `format_sql`.
//!
//! Reads SQL from the files given (or stdin) and prints each statement in
//! `GoogleSQL`'s canonical layout. With `--check` nothing is printed; the exit
//! status says whether every input was already formatted.
//!
//! Comments are not preserved: the formatter works from each statement's parsed
//! form, so `--check` also reports a file whose only difference is a comment.
//!
//! Run with: `echo 'select a,b from t' | cargo run --example sqlfmt`
//!
//! Exit status: 0 ok, 1 `--check` found unformatted input, 2 error.

#[path = "common/mod.rs"]
mod common;

use googlesql::Module;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            eprintln!("sqlfmt: {message}");
            ExitCode::from(2)
        }
    }
}

/// Returns `Ok(false)` when `--check` found input that differs from its formatting.
fn run() -> Result<bool, String> {
    let (flags, paths): (Vec<String>, Vec<String>) =
        std::env::args().skip(1).partition(|a| a.starts_with("--"));
    let mut check = false;
    for flag in &flags {
        match flag.as_str() {
            "--check" => check = true,
            other => {
                return Err(format!(
                    "unknown flag {other} (usage: sqlfmt [--check] [FILE...])"
                ));
            }
        }
    }

    let mut module = Module::new().map_err(|e| e.to_string())?;
    let mut all_formatted = true;
    for (name, sql) in common::read_inputs(&paths)? {
        let formatted = format_script(&mut module, &sql).map_err(|e| format!("{name}: {e}"))?;
        if check {
            if formatted.trim_end() != sql.trim_end() {
                println!("{name}: not formatted");
                all_formatted = false;
            }
        } else {
            print!("{formatted}");
        }
    }
    Ok(all_formatted)
}

/// Formats every statement of a script, each terminated by `;` and separated by a blank line.
fn format_script(module: &mut Module, sql: &str) -> Result<String, googlesql::Error> {
    let parsed = module.parse_script_statements(sql)?;
    if let Some(err) = parsed.error() {
        return Err(googlesql::Error::GoogleSql(err.clone()));
    }
    let mut out = Vec::new();
    for stmt in parsed.statements() {
        out.push(format!(
            "{};\n",
            module
                .format_sql(stmt.canonical_sql())?
                .trim_end()
                .trim_end_matches(';')
        ));
    }
    Ok(out.join("\n"))
}
