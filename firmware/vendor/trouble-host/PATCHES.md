# Local patches to `trouble-host` 0.8.0

This directory is a copy of `trouble-host 0.8.0` from crates.io, wired in with
`[patch.crates-io]` in `firmware/Cargo.toml`.  Re-check these two patches when
upgrading; delete the copy as soon as upstream exposes the same API.

## 1. `Stack::set_random_generator_seed` is public (`src/lib.rs`)

`SecurityManager::set_random_generator_seed` already exists (and re-derives the
LESC keypair), but it is `pub(crate)`, so a firmware cannot replace the constant
`ChaCha12Rng::from_seed([0u8; 32])` seed the security manager is built with.  A
keyboard in the field must not derive its pairing keys from a known constant, so
`Stack` now exposes:

```rust
#[cfg(feature = "security")]
pub fn set_random_generator_seed(&self, seed: [u8; 32])
```

The keyboard calls it once at start-up with 32 bytes from `LeRand` (the
SoftDevice Controller's hardware RNG), before any central can connect.

Upstream: https://github.com/embassy-rs/trouble — should be an easy PR.
