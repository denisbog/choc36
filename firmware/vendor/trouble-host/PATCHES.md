# Local patches to `trouble-host` 0.8.0

This directory is a copy of `trouble-host 0.8.0` from crates.io, wired in with
`[patch.crates-io]` in `firmware/Cargo.toml`.  Re-check these patches when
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

## 2. `GATT_CLIENT_NOTIFICATION_MTU` follows the packet pool (`build.rs`)

Upstream's `build.rs` derives the notification buffer MTU from
`DEFAULT_PACKET_POOL_MTU` only when a `default-packet-pool-mtu-*` feature is set,
and otherwise falls back to 512 "the largest allowed value".  The pool itself
then keeps its 251-byte default, so a build without an explicit pool feature
gets 512-byte notification slots on a 251-byte pool -- and that combination
hard-faults on the XIAO nRF52840 right at start-up: the keyboard resets into the
UF2 bootloader before USB comes up, i.e. it looks like an image that never runs.

Found while adding the `att-mtu-*` features (they are exactly "no pool MTU
feature set" builds).  The patch always derives the value from the pool:

```rust
let notification_mtu = pool.value.saturating_sub(7).min(512);
```

Upstream: https://github.com/embassy-rs/trouble — same kind of PR as the first
patch.
