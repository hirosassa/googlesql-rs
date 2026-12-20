//! Shared by the fuzz targets (`#[path]`-included, not a target itself).
//!
//! Building a `Module` is expensive, so each target keeps one for the whole run
//! and replaces it only when the engine reports a non-SQL failure, such as a
//! poisoned instance after a guest trap (deep nesting can cause one). The targets
//! treat that failure as a finding and abort; the replacement keeps the shared
//! module from staying unusable in a target that chooses to continue.
#![allow(dead_code, reason = "each target uses a subset")]

use googlesql::{Error, Module};

/// Deep nesting (about 1600 chained terms, ~3 KiB) trips the engine's documented
/// call-depth limit, which returns `Error::Wasm` and poisons the module. That is
/// expected behaviour, not a finding, so inputs stay well below it.
pub const MAX_INPUT_BYTES: usize = 1024;

pub struct Engine {
    module: Option<Module>,
}

impl Engine {
    pub const fn new() -> Self {
        Self { module: None }
    }

    /// Runs `f` on the shared module, creating it on first use. An `Error`
    /// other than `GoogleSql` (a syntax/analysis error is a normal answer) drops
    /// the module so the next call starts from a fresh instance.
    pub fn run<T>(&mut self, f: impl FnOnce(&mut Module) -> Result<T, Error>) -> Result<T, Error> {
        let module = match &mut self.module {
            Some(m) => m,
            slot @ None => slot.insert(Module::new()?),
        };
        let result = f(module);
        if matches!(&result, Err(e) if !matches!(e, Error::GoogleSql(_))) {
            self.module = None;
        }
        result
    }
}

/// Utf-8 text within the size cap, or `None` to skip the input.
pub fn sql_text(data: &[u8]) -> Option<&str> {
    if data.len() > MAX_INPUT_BYTES {
        return None;
    }
    std::str::from_utf8(data).ok()
}
