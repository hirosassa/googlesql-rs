//! `parse_statement` and `format_sql` must not panic, abort or hang on any text.
//!
//! An `Error::GoogleSql` is the normal answer for bad SQL. Any other error means
//! the engine itself failed (trap, protocol mismatch) and is reported as a crash.
#![no_main]

use std::cell::RefCell;

use googlesql::Error;
use libfuzzer_sys::fuzz_target;

#[path = "support.rs"]
mod support;

thread_local! {
    static ENGINE: RefCell<support::Engine> = const { RefCell::new(support::Engine::new()) };
}

fn engine_ok<T>(what: &str, sql: &str, r: Result<T, Error>) {
    match r {
        Ok(_) | Err(Error::GoogleSql(_)) => {}
        Err(e) => panic!("{what} engine failure on {sql:?}: {e}"),
    }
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
    ENGINE.with(|e| {
        let mut e = e.borrow_mut();
        engine_ok("parse_statement", sql, e.run(|m| m.parse_statement(sql)));
        engine_ok("format_sql", sql, e.run(|m| m.format_sql(sql)));
    });
}
);
