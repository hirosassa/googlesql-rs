//! Whatever `format_sql` accepts must format to text that parses again, and
//! formatting that text must change nothing: `format(format(x)) == format(x)`.
#![no_main]

use std::cell::RefCell;

use googlesql::Error;
use libfuzzer_sys::fuzz_target;

#[path = "support.rs"]
mod support;

thread_local! {
    static ENGINE: RefCell<support::Engine> = const { RefCell::new(support::Engine::new()) };
}

fuzz_target!(|data: &[u8]| {
    let Some(sql) = support::sql_text(data) else {
        return;
    };
    ENGINE.with(|e| {
        let mut e = e.borrow_mut();
        let once = match e.run(|m| m.format_sql(sql)) {
            Ok(once) => once,
            Err(Error::GoogleSql(_)) => return,
            Err(err) => panic!("format_sql engine failure on {sql:?}: {err}"),
        };
        // `parse_statements`, not `parse_statement`: the formatter keeps `;`
        // separators, so a multi-statement input formats to multiple statements.
        if let Err(err) = e.run(|m| m.parse_statements(&once)) {
            panic!(
                "formatted output does not re-parse ({err}):\ninput:  {sql:?}\noutput: {once:?}"
            );
        }
        let twice = e
            .run(|m| m.format_sql(&once))
            .unwrap_or_else(|err| panic!("re-format failed ({err}) for {once:?}"));
        assert_eq!(twice, once, "format is not idempotent for {sql:?}");
    });
});
