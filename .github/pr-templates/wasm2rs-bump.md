Automated bump of the pinned `hirosassa/wasm2rs` from `@CURRENT@` to `@LATEST@` (`@REF@`).

## What was updated automatically (`scripts/update-native-guest-lock.sh`)
- `scripts/native-guest.lock` (the single place the wasm2rs ref is pinned): `WASM2RS_REF`, and `CONTENT_SHA256` / `RELEASE_TAG` / `TARBALL_URL` regenerated from the current wasm. `.github/workflows/native.yaml` reads the ref from the lock.

## Checklist (needs a human; none of this was done by the workflow)
- [ ] Compare `CONTENT_SHA256`: if it did not change, the generator output is identical and the two publish steps below can be skipped.
- [ ] Publish the native guest: run `release-native-guest` (Actions → workflow_dispatch) **on this branch**. It regenerates from the lock, asserts `CONTENT_SHA256`, and uploads to `RELEASE_TAG`. This is an external publish, so it is not done here.
- [ ] Publish the native-ffi cdylib: push a new `native-ffi-v*` tag (`native-ffi-release`), bump `NATIVE_FFI_TAG` in `build.rs` and run `scripts/update-native-ffi-pins.sh` with the published checksums.
- [ ] Confirm the `native` workflow (differential tests) is green.

## CI note
A PR opened with `GITHUB_TOKEN` does not trigger the `test` / `native` workflows. Close and reopen the PR (or push an empty commit) to run them. A PAT or GitHub App token stored as a secret would remove that step; none has been created.
