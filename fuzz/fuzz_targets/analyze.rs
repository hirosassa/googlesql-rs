//! `analyze_statement` against a small fixed catalog must not panic or abort.
//!
//! The catalog is plain data (`TableDef`), passed on every call; the `Module` is
//! shared across inputs and recreated by `support::Engine` after an engine-level
//! failure.
#![no_main]

use std::cell::RefCell;

use googlesql::{ColumnDef, ColumnType, Error, TableDef};
use libfuzzer_sys::fuzz_target;

#[path = "support.rs"]
mod support;

thread_local! {
    static ENGINE: RefCell<support::Engine> = const { RefCell::new(support::Engine::new()) };
}

fn column(name: &str, ty: ColumnType) -> ColumnDef {
    ColumnDef {
        name: name.to_string(),
        ty,
    }
}

fn catalog() -> Vec<TableDef> {
    vec![
        TableDef {
            name: "t1".to_string(),
            columns: vec![
                column("a", ColumnType::Int64),
                column("b", ColumnType::String),
                column("c", ColumnType::Float64),
                column("d", ColumnType::Timestamp),
            ],
        },
        TableDef {
            name: "t2".to_string(),
            columns: vec![
                column("a", ColumnType::Int64),
                column("x", ColumnType::Bool),
            ],
        },
    ]
}

fuzz_target!(
    // Build the `Module` before the first input: libFuzzer's hang timeout does
    // not cover initialization, and instantiation is by far the slowest step.
    init: {
        ENGINE.with(|e| {
            e.borrow_mut()
                .run(|_| Ok(()))
                .expect("engine failed to start");
        });
    },
    |data: &[u8]| {
    let Some(sql) = support::sql_text(data) else {
        return;
    };
    let tables = catalog();
    ENGINE.with(|e| {
        match e
            .borrow_mut()
            .run(|m| m.analyze_statement_with_catalog(sql, &tables))
        {
            Ok(()) | Err(Error::GoogleSql(_)) => {}
            Err(err) => panic!("analyze engine failure on {sql:?}: {err}"),
        }
    });
}
);
