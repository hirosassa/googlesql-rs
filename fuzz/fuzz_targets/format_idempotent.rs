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
        let once = match e.run(|m| m.format_sql(sql)) {
            Ok(once) => once,
            Err(Error::GoogleSql(_)) => return,
            Err(err) => panic!("format_sql engine failure on {sql:?}: {err}"),
        };
        // `parse_statements`, not `parse_statement`: the formatter keeps `;`
        // separators, so a multi-statement input formats to multiple statements.
        // A syntax error shows up in `error()`, not as `Err`.
        match e.run(|m| m.parse_statements(&once)) {
            Ok(p) if p.is_complete() && !p.statements().is_empty() => {}
            // Needs a language feature the module does not enable (e.g. QUALIFY);
            // only a regression if the input itself parsed.
            Ok(_) if !matches!(e.run(|m| m.parse_statements(sql)), Ok(p) if p.is_complete()) => {
                return;
            }
            Ok(p) => panic!(
                "formatted output does not re-parse ({:?}):\ninput:  {sql:?}\noutput: {once:?}",
                p.error()
            ),
            Err(err) => panic!("parse_statements engine failure on {once:?}: {err}"),
        }
        // googlesql.wasm v0.5.0 formats a nested prefix `**` differently on the
        // second pass (`** (** (a))` -> `** ** (a)`), see #265. The re-parse check
        // above still applies; only the idempotence assertion is skipped.
        if sql.contains("**") {
            return;
        }
        let twice = e
            .run(|m| m.format_sql(&once))
            .unwrap_or_else(|err| panic!("re-format failed ({err}) for {once:?}"));
        assert_eq!(twice, once, "format is not idempotent for {sql:?}");
    });
}
);
