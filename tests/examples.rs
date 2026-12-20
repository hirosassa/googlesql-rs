//! Smoke tests for the CLI examples (`sqlfmt`, `lineage`, `lint`).
//!
//! `cargo test` builds every example, so the binaries sit next to the test
//! executable's `deps/` directory; each test pipes SQL through one and checks the
//! output and exit status.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test code"
)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::Once;

/// Locates a built example by walking up from the test executable.
///
/// Final artifacts land in `<target>/<profile>/examples/`, but depending on
/// cargo's layout the test executable itself may sit in `deps/` or under a
/// separate build dir, so search every ancestor rather than assume a depth.
fn find_example(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|dir| dir.join("examples").join(&file))
        .find(|candidate| candidate.is_file())
}

/// Builds the examples when the test run did not (`cargo llvm-cov` builds only
/// test targets, and into its own target dir). The nested cargo uses the
/// outer run's target dir and inherits its `RUSTFLAGS`, so it reuses the already
/// compiled dependencies and the examples land where `find_example` looks.
fn build_examples() {
    static BUILT: Once = Once::new();
    BUILT.call_once(|| {
        let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        cmd.args(["build", "--examples", "--no-default-features"]);
        // `cargo llvm-cov` passes its target dir as a CLI flag rather than an
        // env var, so the nested build must be pointed at it explicitly: it is
        // the ancestor of this executable marked with `CACHEDIR.TAG`.
        let exe = std::env::current_exe().unwrap();
        if let Some(target) = exe.ancestors().find(|d| d.join("CACHEDIR.TAG").is_file()) {
            cmd.arg("--target-dir").arg(target);
        }
        // Match the test profile so the examples land beside the test artifacts
        // (`--release` builds have debug assertions off).
        if !cfg!(debug_assertions) {
            cmd.arg("--release");
        }
        let features: Vec<&str> = [
            (cfg!(feature = "wasmtime"), "wasmtime"),
            (cfg!(feature = "native"), "native"),
            (cfg!(feature = "native-ffi"), "native-ffi"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect();
        cmd.args(["--features", &features.join(",")]);
        assert!(
            cmd.status().unwrap().success(),
            "cargo build --examples failed"
        );
    });
}

fn example_path(name: &str) -> PathBuf {
    if let Some(path) = find_example(name) {
        return path;
    }
    build_examples();
    find_example(name).unwrap_or_else(|| panic!("example `{name}` not found after building"))
}

fn run(name: &str, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(example_path(name))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn sqlfmt_formats_stdin() {
    let out = run("sqlfmt", &[], "select a,b from t where a>1");
    assert!(out.status.success());
    assert_eq!(
        stdout(&out),
        "SELECT\n  a,\n  b\nFROM\n  t\nWHERE\n  a > 1;\n"
    );
}

#[test]
fn sqlfmt_formats_every_statement_in_a_script() {
    let out = run("sqlfmt", &[], "select 1; select 2");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "SELECT\n  1;\n\nSELECT\n  2;\n");
}

#[test]
fn sqlfmt_check_flags_unformatted_input() {
    let out = run("sqlfmt", &["--check"], "select 1");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn sqlfmt_check_passes_formatted_input() {
    let out = run("sqlfmt", &["--check"], "SELECT\n  1;\n");
    assert!(out.status.success());
}

#[test]
fn sqlfmt_reports_syntax_errors() {
    let out = run("sqlfmt", &[], "SELECT FROM");
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn lineage_reports_tables_and_columns() {
    let out = run(
        "lineage",
        &["--table", "users=id:INT64,name:STRING,email:STRING"],
        "SELECT id, UPPER(name) AS shout FROM users",
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = stdout(&out);
    assert!(text.contains("users: id, name"), "{text}");
    assert!(!text.contains("email"), "{text}");
    assert!(text.contains("id <- users.id"), "{text}");
    assert!(text.contains("shout <- users.name"), "{text}");
}

#[test]
fn lineage_rejects_unknown_tables() {
    let out = run("lineage", &[], "SELECT 1 FROM missing");
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn lint_flags_select_star() {
    let out = run("lint", &[], "SELECT * FROM t");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stdout(&out).contains("<stdin>:1:8: select-star"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn lint_flags_qualified_star_but_not_count_star() {
    let out = run("lint", &[], "SELECT COUNT(*) FROM t");
    assert!(out.status.success(), "{}", stdout(&out));
    let out = run("lint", &[], "SELECT t.* FROM t");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn lint_flags_dml_without_where() {
    let out = run("lint", &[], "DELETE FROM t;\nUPDATE t SET a = 1");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(text.contains("<stdin>:1:13: dml-without-where"), "{text}");
    assert!(text.contains("<stdin>:2:8: dml-without-where"), "{text}");
}

#[test]
fn lint_accepts_clean_sql() {
    let out = run(
        "lint",
        &[],
        "SELECT a FROM t WHERE a > 1; DELETE FROM t WHERE a = 1",
    );
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn lint_does_not_mistake_a_bare_column_where_for_the_target() {
    let out = run(
        "lint",
        &[],
        "DELETE FROM t WHERE is_deleted; UPDATE t SET a = 1 WHERE flag",
    );
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn lineage_does_not_blame_where_columns_on_a_renamed_output() {
    let out = run(
        "lineage",
        &["--table", "users=id:INT64,name:STRING"],
        "SELECT name AS id FROM users WHERE id > 1",
    );
    let text = stdout(&out);
    assert!(!text.contains("users.id"), "{text}");
}

#[test]
fn error_location_example_reports_the_token_of_an_unresolved_name() {
    let out = run("error_location", &[], "");
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("at      : line 1, column 8"), "{text}");
    assert!(text.contains("offset  : Some(7)"), "{text}");
    assert!(
        text.contains("token   : missing_col (bytes 7..18)"),
        "{text}"
    );
}

#[test]
fn output_columns_example_prints_aliases_and_types() {
    let out = run("output_columns", &[], "");
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("id : INT64"), "{text}");
    assert!(text.contains("full_name : STRING"), "{text}");
}

#[test]
fn referenced_tables_example_lists_columns_per_table() {
    let out = run("referenced_tables", &[], "");
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("users reads: id, name"), "{text}");
    assert!(text.contains("orders reads: user_id, amount"), "{text}");
}
