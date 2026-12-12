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

## 2. SMP handled while the connection is still `Connecting` (`src/connection_manager.rs`)

Upstream only forwarded security-channel PDUs to the security manager for
connections in state `Connected`.  A central can send its `Pairing Request`
as soon as the link is up, before the peripheral has `accept()`ed it, so that
packet was silently dropped and pairing never started.  The match now also
covers `ConnectionState::Connecting`.

## 3. Stray SMP PDUs after pairing completed are ignored (`src/security_manager/mod.rs`)

`SecurityManager::handle_l2cap_command` returns `Error::InvalidState` for an
SMP PDU that arrives when no pairing is *in progress* for the peer: either no
pairing state machine exists, or the (still stored) one has already finished
(the command handlers' early returns in `handle_peripheral`/`handle_central`).
That is the normal case for an extra SMP PDU sent after a (bondless) pairing
completed — e.g. a retransmitted Pairing Confirm.  Upstream propagates the error
through the connection manager to the host runner, which then fails and is
re-initialized, dropping *all* links including the split link between the
keyboard halves.  The patch turns `Err(Error::InvalidState)` into a no-op
(warn + `Ok(())`) when the peer has no *unfinished* pairing state machine;
errors while a pairing *is* in progress still propagate unchanged.
