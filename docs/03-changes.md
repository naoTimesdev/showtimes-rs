# 03 - Changes

What changed, was replaced or was removed. Newest phase last.

## Phase 0

- Added `AGENTS.md` (loaded by Claude Code through `CLAUDE.md`) and this `docs/` folder.

## Phase 1

### Dependencies

| Before | Now | Why |
|---|---|---|
| Own `async-graphql` fork | `async-graphql` 7.2 from crates.io | The fork only changed the hash map returned by data loaders |
| `jwt-lc-rs` | `jsonwebtoken` 12 with `aws-lc-rs` in FIPS mode | Maintained upstream, and it compiles with current toolchains |
| `ahash` | The standard `HashMap` | Only needed because of the fork |

- Signing with `ES256K` (`mode = "es256k1"`) is gone: `jsonwebtoken` does not support it.
- Development builds no longer use LTO, and skip debug info for dependencies. They are much faster to build.
- The minimum Rust version is now 1.94.
