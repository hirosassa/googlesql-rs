Automated bump of the bundled `googlesql.wasm` from `@CURRENT@` to `@LATEST@` (goccy/googlesql-wasm).

**This PR is a draft because the host ABI needs a human check.** The wasm renumbers `w_<svc>_<mid>` exports between releases and the `SVC_*` / `MID_*` constants in `src/` cannot be remapped automatically.

## What was updated automatically (`scripts/update-wasm.sh`)
- `build.rs`: version, URL and SHA256.
- `scripts/native-guest.lock`: `WASM_VERSION`, and `CONTENT_SHA256` / `RELEASE_TAG` / `TARBALL_URL` regenerated from the new wasm with the lock's `WASM2RS_REF`.

## ABI check (`scripts/check-wasm-abi.py`)
@ABI@

A clean result only proves every referenced `w_<svc>_<mid>` export still exists, not that its signature or meaning is unchanged. The default `native-ffi` build does not exercise the new wasm until its cdylib is republished, so also run the `native` and wasmtime differential tests.

## Checklist (needs a human; none of this was done by the workflow)
- [ ] Review the ABI check above and remap `SVC_*` / `MID_*` ids in `src/` where reported (see `docs/NATIVE.md`).
- [ ] Publish the native guest: run `release-native-guest` (Actions → workflow_dispatch) **on this branch**. It regenerates from the lock, asserts `CONTENT_SHA256`, and uploads to `RELEASE_TAG`. This is an external publish, so it is not done here.
- [ ] Publish the native-ffi cdylib: push a new `native-ffi-v*` tag (`native-ffi-release`), bump `NATIVE_FFI_TAG` in `build.rs` and run `scripts/update-native-ffi-pins.sh` with the published checksums.
- [ ] Mark ready for review once CI is green.

## CI note
A PR opened with `GITHUB_TOKEN` does not trigger the `test` / `native` workflows. Close and reopen the PR (or push an empty commit) to run them. A PAT or GitHub App token stored as a secret would remove that step; none has been created.
