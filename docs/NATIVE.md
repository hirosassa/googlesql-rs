# Native backend (wasm2rs) — design and Phase 4 spike results

> The sections *Conclusion* through *Differential results* record the original
> spike; the numbers in them are as measured then. The pins and procedures in
> *Reproduction*, *Using the prebuilt guest*, *Prebuilt native-ffi* and the
> call-depth section are kept current; the pinned versions live in
> `scripts/native-guest.lock` (guest wasm, wasm2rs) and `build.rs` (`native-ffi` tag), not here.

Target: replace the wasmtime engine with **googlesql.wasm transpiled to standalone
Rust** by [`wasm2rs`](https://github.com/hirosassa/wasm2rs), linked directly with no
wasm runtime and no JIT. This is the source-compiled `native` engine; its prebuilt
sibling, `native-ffi`, is now the crate's **default** backend, while `wasmtime` is
the opt-in portable engine.

## Conclusion: viable — proven byte-for-byte against wasmtime for parse, format, and analyze

The wasm2rs output type-checks and runs. With a hand-written host-imports shim and a
generated export dispatch, the native engine drives the same `GuestInstance` trait as
wasmtime and produces **identical results** across the parser, formatter, and analyzer.
The analyzer's timezone dependency is resolved by rooting the guest's single WASI preopen
at `/` (see *Timezone*), matching the wasmtime backend's read-only `/` preopen.

The engine is wired behind the `native` cargo feature (`Module::new_native`). The default
build uses the prebuilt `native-ffi` cdylib of the same engine; enable `wasmtime` for the
runtime engine (it takes precedence for `Module::new` when both are on).

## Architecture

```
googlesql.wasm ──wasm2rs──▶ native/guest/         (crate `guest`, ~122MB / 2.6M LOC)
                            pub struct Instance<H: Imports>
                            pub trait  Imports          (28 host imports: 25 C++ env + wasmify + 2 WASI)
                            pub fn     func{N}(&mut self, …)   (one per wasm function)

src/native_backend.rs  (feature = "native")
  HostImports         impl guest::Imports    — C++ runtime stubs (zero results; throw traps)
  NativeInstance      impl crate::GuestInstance — alloc/free/read/write/call_rpc/call_named
  include!("../native/dispatch.rs")           — (svc,mid)/name → func{N} fn-pointer dispatch
```

The engine surface is the crate's existing `GuestInstance` trait (`src/backend.rs`):
`alloc/free/write/read` + `call_rpc(svc,mid,ptr,len)` + `call_named(name,ptr,len)`. All
request marshaling and the packed-response decode stay engine-agnostic in `Module`, so
the native engine is purely the six raw operations. `Module::from_backend` is the
injection seam; the native engine plugs in as `Module::new_native()`.

The stub semantics mirror the wasmtime `env` stubs exactly (zero result values; a C++
`__cxa_throw` traps; `wasmify::callback_invoke` returns 0). That parity is what lets the
differential tests demand byte-for-byte agreement.

## Reproduction

Prerequisites: a `wasm2rs` checkout (default `../wasm2rs`; `WASM2RS_DIR` overrides), `wasm-tools`
on `PATH`, and the SHA-pinned `googlesql.wasm` (`build.rs`), by default at `spike/googlesql.wasm`
(not committed; `GOOGLESQL_WASM` points elsewhere). It must match the SHA in `build.rs` so
native and wasmtime compare the same module.

```bash
scripts/gen-native-guest.sh          # transpile + generate native/guest and native/dispatch.rs
cargo test --features native --lib 'native_backend::'   # differential tests vs wasmtime
```

A split transpile emits `lib.rs` and `funcs_N.rs` (wasm2rs 0.6 keeps data segments inline; its
`--data-files` option, which would add `data_N.bin` side files, is not used), so anything copying
the tree must take the whole `native/guest` directory (the pack / fetch / digest scripts already
do). `gen-native-guest.sh` clears the previous output first so stale files (for example the
`data_N.bin` files an earlier wasm2rs wrote) cannot skew the digest.

`native/`'s generated sources are gitignored (~122MB, regenerated); only the guest crate's
tiny `native/guest/Cargo.toml` is committed, so Cargo can resolve the optional `guest`
path-dependency (and a fresh checkout / default build works) without the generated code
present. `scripts/gen-native-dispatch.py` emits the 26,316-arm `(svc,mid) → func{N}` table
plus the by-name table from the wasm export section.

### Faster builds (parallel frontend)

The generated `guest` crate is ~2.6M LOC and its single-threaded type/borrow check
dominates a native build. `-Zthreads` runs that frontend across all cores (locally the
`guest` compile drops ~776s → ~362s). It parallelises only the frontend, so codegen is
byte-identical to a single-threaded build (runtime-neutral — verified by the native
benches). The flag is nightly-only, so `RUSTC_BOOTSTRAP=1` opts stable into it:

```bash
RUSTC_BOOTSTRAP=1 RUSTFLAGS="-Zthreads=$(nproc)" cargo build --release --features native
```

The `native` CI jobs set the same env, so their builds get the win too.

## Using the prebuilt guest (no toolchain)

Generating the guest needs a `wasm2rs` checkout, `wasm-tools`, and `python3`. To skip that,
fetch the pre-generated tree from a GitHub Release instead:

```bash
scripts/fetch-native-guest.sh        # download + extract + verify native/guest and native/dispatch.rs
cargo build --release --features native
```

`scripts/native-guest.lock` pins the inputs the tree is generated from — the
SHA-pinned `googlesql.wasm` (`WASM_VERSION`, resolved via `build.rs`), a `wasm2rs` commit
(`WASM2RS_REF`, the single place it is recorded) and the guest call-depth limit
(`CALL_DEPTH_LIMIT`; see [below](#deeply-nested-sql-the-guest-call-depth-limit)) — together
with `CONTENT_SHA256`, the canonical hash of the generated files
(`scripts/native-guest-digest.sh`). wasm2rs output is deterministic, so that digest is
reproducible from the pins; the fetch script verifies the extracted tree against it, so
integrity rests on file **content**, not the tar/gzip framing. `GUEST_TARBALL=/path.tar.gz`
uses a local tarball instead of downloading (offline / CI). The current release is
the lock's `RELEASE_TAG` (`native-guest-<wasm>-<wasm2rs ref7>-d<depth>`; the tag encodes the
three pins). The release workflow
(`.github/workflows/release-native-guest.yaml`, manual) regenerates from the pins, asserts
the digest, and publishes the tarball; the `prebuilt` job in `native.yaml` exercises the
pack → fetch → verify roundtrip on every native-touching PR.

Moving a pin: `.github/workflows/wasm-update.yaml` (googlesql.wasm) and
`wasm2rs-update.yaml` (wasm2rs) open the PR, rewriting `build.rs` / the lock via
`scripts/update-wasm.sh` and `scripts/update-native-guest-lock.sh`. Publishing the Release assets
(`release-native-guest`, `native-ffi-release`) and remapping the `SVC_*`/`MID_*` ids stay manual;
`scripts/check-wasm-abi.py` (CI: `abi-check.yaml`) lists the ids the pinned wasm no longer exports.

What this does **not** remove is the one-time optimized compile: the `guest` crate builds at
`opt-level = 3` for real native performance (its `[profile.release]`), which takes tens of
minutes on first build and is then cached. A precompiled `rlib` is tied to an exact
rustc/target and so cannot be distributed portably — only the generated **source** is
prebuilt, not its object code. The `native-ffi` feature below removes that compile too.

## Prebuilt native-ffi (no compile) — the C-ABI cdylib

The `native-ffi` feature reaches the *same* wasm2rs engine as `native`, but through a flat
C ABI exported by a prebuilt shared library (`native/guest-ffi`, a `cdylib`) instead of the
`guest` path-dependency. It unlocks `Module::new_native_ffi()`; every method past
construction is backend-agnostic, so the engine choice is invisible. Because the optimized
(opt-level-3) object code ships in the cdylib, a consumer links it in seconds instead of
paying the tens-of-minutes `guest` compile.

Why a cdylib and not a `staticlib` (`.a`)? An `rlib` is rustc-version-locked; a C-ABI object
archive is not, but a Rust `staticlib` still **leaks one fixed-name std symbol**
(`rust_eh_personality`), so linking it into a consumer built with a *different* rustc
collides on that symbol — a warning on macOS `ld`, a hard error on GNU `ld`. A `cdylib` keeps
its bundled `std` internal and exports only the flat C entry points, so it links cleanly
under **any** consumer toolchain (verified across stable 1.94, 1.96, and nightly). The C
boundary is per-query (six ops: alloc/write/call/read/free), so the indirection is
negligible — single-threaded parse/format/analyze latencies match the directly-linked
`native` engine.

```bash
# Default: build.rs downloads the prebuilt cdylib for your target and links it.
cargo build --release --features native-ffi

# Local development, or a target with no published prebuilt: build the cdylib
# yourself and point GUEST_FFI_LIB at the output directory.
cargo build --release --manifest-path native/guest-ffi/Cargo.toml
GUEST_FFI_LIB=native/guest-ffi/target/release cargo build --release --features native-ffi
```

`build.rs` resolves the cdylib in priority order, mirroring the wasm above:

1. **`GUEST_FFI_LIB`** — a directory holding a locally built cdylib (`libguest_ffi.{dylib,so}`
   / `guest_ffi.dll`). Used as-is; nothing is downloaded.
2. A **verified cached copy** in `OUT_DIR` from an earlier build.
3. **Download** the target's asset from the `native-ffi-v*` GitHub Release, zstd-decompress
   it, and verify its SHA256 (pinned per target in `build_helpers.rs`) before caching and
   linking it. `GUEST_FFI_URL_BASE` overrides the download base (a mirror, or a `file://`
   directory for offline builds).

The cdylib is built with an `@rpath/libguest_ffi.dylib` install name (a bare `libguest_ffi.so`
`SONAME` on ELF), so a consumer records a *relocatable* reference to it rather than the build
machine's absolute path. Resolving that reference at run time is the **consumer's**
responsibility: a build script's `-rpath` reaches only its own crate's link, never a
downstream binary's, so this crate cannot bake the rpath in for you. Instead it publishes the
resolved directory as `DEP_GUEST_FFI_LIBDIR` (via `links = "guest_ffi"`); add a build script to
the crate that produces the final binary that turns it into the run-time search paths:

```rust
// build.rs in the crate that builds the final binary (e.g. a CLI).
fn main() {
    // Development (`cargo run`/`cargo test`): load the cdylib from wherever
    // googlesql resolved it — OUT_DIR on the download path, or your GUEST_FFI_LIB.
    if let Ok(dir) = std::env::var("DEP_GUEST_FFI_LIBDIR") {
        println!("cargo::rustc-link-arg=-Wl,-rpath,{dir}");
    }
    // Shipped binary: load a copy of libguest_ffi.{dylib,so} placed next to the
    // executable (e.g. in a release tarball).
    let origin = if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        "@executable_path"
    } else {
        "$ORIGIN"
    };
    println!("cargo::rustc-link-arg=-Wl,-rpath,{origin}");
}
```

`DEP_GUEST_FFI_LIBDIR` is only exposed to a **direct** dependent of `googlesql`, so the crate
that builds the final binary must depend on `googlesql` directly (not merely transitively) to
receive it. With that build script, a `native-ffi` binary works in development *and* as a
relocatable artifact: ship `libguest_ffi.{dylib,so}` next to the executable and it loads via
the `@executable_path`/`$ORIGIN` rpath. Note that `cargo install` copies only the binary (not the
cdylib), so distribute the two together via a tarball/package rather than `cargo install`.
Without such a build script the binary only runs where the build-time directory still exists.

A target absent from the pin table in `build_helpers.rs`, or one whose pin is still the
`PENDING_RELEASE` sentinel, has no usable download: the build fails with a clear message and
you must build from source and set `GUEST_FFI_LIB`. Shipped targets: `aarch64-apple-darwin`,
`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`.

The cdylib currently shipped is `native-ffi-v0.1.4` (`NATIVE_FFI_TAG` in `build.rs`), built
from the call-depth-limited guest above and the googlesql.wasm v0.5.0 guest. **Publishing.** `.github/workflows/native-ffi-release.yml` (triggered by pushing a
`native-ffi-v*` tag) rebuilds the cdylib for every target from the pinned inputs — the same
`googlesql.wasm` and `wasm2rs` commit as `native-guest.lock`, digest-asserted — compresses
each with zstd, and uploads them to that Release. It then prints the published checksums;
feed them into `scripts/update-native-ffi-pins.sh <tag>` to rewrite `NATIVE_FFI_TAG`
(`build.rs`) and the per-target pins (`build_helpers.rs`), and commit the result before
downstream builds can fetch. The `native-ffi` job in `native.yaml` exercises the whole
fetch → decompress → verify → link → differential-test chain on every native-touching PR.

### Boundary contract (status codes, poisoning, ABI version)

Every `guest_*` entry point returns an `i32` status: `0` ok, `1` invalid pointer / out-of-range
guest memory, `2` no matching export, `3` guest allocator out of memory (`wasm_alloc` returned
NULL for a non-empty request — the reference wazero glue treats that as OOM too), `4` instance
poisoned, `-1` guest trap caught. A trap leaves the guest half-executed, so the instance is
**poisoned**: the library answers every later call with `4`, and only `guest_free_instance` is
allowed. The Rust shim also remembers the poisoned state itself (it fails fast without crossing
the FFI), so a prebuilt library that predates codes `3`/`4` is still guarded, and maps all codes
through one function (`status_to_result`). `wasm_init`'s returned status is intentionally not a
failure signal (the reference glue and the wasmtime backend ignore it; only a trap fails).

The library also exports `guest_abi_version() -> u32` (currently `1`). `NativeFfiInstance::new`
calls it before anything else and fails with `Error::Instantiate` when it differs from the
shim's `EXPECTED_GUEST_ABI_VERSION`. The cdylib is linked, not `dlopen`ed, so a library without
the symbol (any release before `native-ffi-v0.1.3`) fails at link time instead; only a
version mismatch is a runtime error.

### Deeply nested SQL: the guest call-depth limit

The transpiled guest recurses on the **host's native stack**, and a native stack overflow aborts
the process (it is not a panic, so no `catch_unwind` can turn it into an error). To keep that from
happening, the guest is generated with wasm2rs's `--call-depth-limit=N`: every defined function
counts its nesting in a thread-local, and a call that would nest deeper than `N` traps with a typed
`Wasm2RsTrap::CallStackExhausted`. The trap surfaces as an ordinary `Error::Wasm` (`native-ffi`:
`guard` catches it and the instance is poisoned, see above; `native`: `NativeInstance` catches the
typed trap and poisons likewise), so deeply nested SQL is rejected like any other bad input.

**The limit is `CALL_DEPTH_LIMIT=1800`** (pinned in `scripts/native-guest.lock`, which
`scripts/gen-native-guest.sh` reads, so the prebuilt guest, the cdylib and a from-source build all
agree). wasm2rs places the guard only on the call-graph nodes a recursion must pass through (about
540 of the guest's 40,855 functions), so the counted depth is much smaller than the number of
native frames: the worst case measured is about 2.6 KB of native stack per *counted* frame. The
worst over-limit input (a `1+1+…` chain) peaks at 4.7 MB, which fits the 8 MB default of a main
thread with a 1.7x margin. It does **not** fit the 2 MB default of a spawned thread (see the
trade-off below). Measured on `aarch64-apple-darwin` with the optimized cdylib and the analyzer
entry point `Module::analyze_output_columns` (the probe SQL is synthetic; other targets were not
measured):

| shape | deepest nesting that still analyzes | min. native stack that survives 20,000 levels (limit trips) |
|---|---|---|
| nested scalar subqueries `(SELECT (SELECT …))` | 162 | 3.5 MB |
| `1+1+…` chain | 446 | 4.7 MB |
| nested function calls `ABS(ABS(…))` | 446 | 4.5 MB |
| nested `CASE WHEN TRUE THEN CASE …` | 446 | 3.1 MB |
| nested `FROM (SELECT * FROM (…))` | 445 | 1.1 MB |
| nested `WITH a AS (WITH …)` | 254 | 1.3 MB |

An ordinary analysis, including a CTE/subquery/CASE statement, a 500-term `OR` chain or a
5,000-element `IN` list, stays far below the limit and uses well under 100 KB of stack. For
comparison the `wasmtime` engine (its default 512 KB wasm stack) already rejects 169 nested
subqueries, a 257-term chain and 284 nested calls, so the limit admits about the same nesting as
`wasmtime` for subqueries and more for expression chains. Flat `AND` chains and `UNION ALL` lists
do not recurse (a million terms analyze fine). The parser alone is not limited by this (a million
nested parentheses parse fine); the recursion that matters is in analysis.

**Trade-off: 8 MB, not 2 MB.** A 2 MB spawned-thread stack would need a limit of roughly 450
(`2 MB * 0.75 / 2.6 KB` is about 580, rounded down), i.e. only ~40 nested subqueries or ~110
chained terms, below what real generated SQL can reach. So the default protects the main thread
and any thread with at least ~6 MB; on a 2 MB thread (the `std::thread::spawn` default, also
common for async worker threads) a hostile query can still overflow before the limit trips. For
such threads either regenerate with `CALL_DEPTH_LIMIT=450` or run the module on a larger stack as
below. The 1800 figure was checked end to end: with the optimized cdylib, over-limit input of every
shape above returns `Error::Wasm` on an 8 MB thread, and the minimum surviving stacks above are
all at most 4.7 MB.

`tests/native.rs` and `tests/native_ffi.rs` check that SQL nested past the limit is an `Error::Wasm`
and SQL within it still analyzes. CI builds the guest unoptimized (frames about 100x bigger), so
they run on a 512 MiB thread; set `GOOGLESQL_TEST_STACK_KB=8192` against an optimized cdylib
(`GUEST_FFI_LIB`) to re-check the 8 MB claim.

Cost: the guard is a thread-local read, compare and write per guarded function entry plus a drop on
exit, and it also grows the code slightly (the release cdylib is 47.3 MB, from 45.4 MB without it).
Measured on `aarch64-apple-darwin` (release cdylib, a CTE + CASE + subquery statement, 500
iterations, three alternating runs against a no-guard build): `analyze_output_columns` 790 us ->
810 us (about +2%) and `parse_statement` 134 us -> 136 us (about +1%), i.e. within a few percent
(an earlier guard on every function cost +114% / +47%).

To change the limit, regenerate with `CALL_DEPTH_LIMIT=<n> scripts/gen-native-guest.sh` and build
the cdylib or the `native` feature from source (`CALL_DEPTH_LIMIT=0` disables it again). A value
other than the pinned one changes the content digest, so it cannot be combined with
`fetch-native-guest.sh`'s verification. Size `n` to the stack your threads actually have:
roughly `n * 2.6 KB` must fit, minus the caller's own frames.

Prebuilt `native-ffi` cdylibs published before the limit (up to `native-ffi-v0.1.2`) do not have
it and still abort on a stack overflow. With such a library, for untrusted SQL, use the `wasmtime`
feature or run the module on a thread with a large stack (256 MB is ample; it is virtual memory,
committed only as used):

```rust
let handle = std::thread::Builder::new()
    .stack_size(256 << 20)
    .spawn(move || {
        let mut module = googlesql::Module::new()?;
        module.analyze_output_columns(&sql, &[])
    })?;
```

## Differential results

`src/native_backend.rs` (`#[cfg(test)]`) constructs both engines in one process and
compares output for the same SQL:

| Test | Result |
|---|---|
| `format_sql_matches_wasmtime` | ✅ native `format_sql` == wasmtime, byte for byte |
| `parse_statement_matches_wasmtime` | ✅ native canonical SQL == wasmtime |
| `parse_error_matches_wasmtime` | ✅ a syntax error is an `Err`, not a panic/success |
| `analyze_expression_matches_wasmtime` | ✅ native inferred type == wasmtime, byte for byte (timezone path) |
| `analyze_statement_matches_wasmtime` | ✅ native analysis succeeds where wasmtime does |

## Build gotchas (both are worked around via `[profile.dev.package.*]`)

1. **Optimizing `guest` is ruinously slow.** At the crate-wide dependency `opt-level = 3`
   the ~2.6M LOC build runs for tens of minutes. The dev/test profile only needs correctness,
   so `guest` is built at `opt-level = 0` there. (Real native performance comes from the
   prebuilt `native-ffi` cdylib, which is optimized.)
2. **Debug info on the inlined `guest` crashes rustc.** Monomorphizing/inlining the huge
   `guest` generics into this crate overflows LLVM's DWARF scope emitter
   (`DwarfCompileUnit::createAndAddScopeChildren`, SIGBUS). Building *this crate* with
   `debug = 0` avoids it without touching the deps' cached artifacts.

## Timezone (resolved)

The analyzer's `AnalyzerOptions` constructor resolves a default timezone via absl cctz,
which reads absolute paths under `/usr/share/zoneinfo` (and may consult `/etc/localtime`).
The wasm2rs-generated WASI shim originally pre-opened only the process CWD (fd 3) and
rejected any absolute path with `ENOTCAPABLE`, so the read failed and the analyzer trapped.

wasm2rs now supports a configurable WASI pre-open root (`Instance::with_preopen_root`), and
`NativeInstance::new` roots the single preopen at `/` — the same read-only `/` preopen the
wasmtime backend already relies on. Those absolute reads now resolve, and the analyzer
matches wasmtime (the resolved *value* of the default zone is irrelevant to the analyzed
type, which is what the differential tests compare). Containment is unchanged: the shim
still refuses `..` escapes lexically, so `/` grants read-only reach, not traversal out.

## Landing status

The source-compiled engine is the opt-in `native` feature (`Module::new_native()`); its
prebuilt sibling `native-ffi` (`Module::new_native_ffi()`) is the crate's **default**
backend, so `Module::new()` links the cdylib unless `wasmtime` is enabled, which takes
precedence for `Module::new()` (see the README's *Execution backends*). A public-API smoke
test in `tests/native.rs` / `tests/native_ffi.rs` pins each surface, alongside the in-crate
differential tests. Only the guest crate's `native/guest/Cargo.toml` is committed (the ~122MB
generated sources stay gitignored), which is enough for Cargo to resolve the optional
path-dependency, so a fresh checkout builds without the generated code. The `test` workflow
lints and tests the `wasmtime` backend only; the dedicated `native` workflow regenerates
`guest` from the pinned wasm and runs clippy plus the differential tests, and builds /
verifies the prebuilt-guest and `native-ffi` roundtrips.

The generated guest is also published as a Release asset so the `native` feature can be
built without the wasm2rs toolchain — see [Using the prebuilt guest](#using-the-prebuilt-guest-no-toolchain).
A precompiled (optimized) `rlib` guest is out of scope: an `rlib` is not portably
distributable, so only the generated source is prebuilt; `native-ffi` is the answer for
optimized object code. The response-buffer leak on the read-error path found during the
spike was fixed in #140.
