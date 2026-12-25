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

## 4. New connections are bondable from the start (`src/connection_manager.rs`)

Because patch 2 now processes an SMP `Pairing Request` that arrives while the
connection is still `Connecting` (before the application has `accept()`ed it and
called `set_bondable(true)`), the default `bondable = false` made that pairing
proceed without bonding (`pairing complete, security true, bond false`).  Nothing
was stored, so the host had to pair again on every wake — and left the finished
pairing state machine behind for the bug in patch 6.  `connect_with_rpas` now
sets `storage.bondable = true` for every new connection; this firmware wants all
links (HID hosts and the split link) bondable.

## 5. Host-resolved RPA is used for SMP f5/f6 (`src/connection_manager.rs`)

Backport of upstream 616e236 (`fix(security): pair with the peer's on-air
address when the host resolved its RPA`).  A bonded peer reconnecting from an
RPA that the host (not the controller) resolved has `peer_identity` set to the
bond identity and `resolvable_addrs.peer` empty; `connection_peer_address` then
used the identity address for LESC f5/f6 while the peer used the RPA on air, so
pairing failed the DHKey check.  Record the event address as the peer RPA when
`identity.addr != peer_addr`.

## 6. A finished pairing state machine is not reused (`src/security_manager/mod.rs`)

`pairing_sm_for` matched a finished (`Success` / `Error`) pairing state machine,
so a later encryption event for the same peer called `handle_event` on a
finished state.  `Pairing::handle_input` turned that into `Error::InvalidState`,
`handle_security_error` logged `Handling of command failed InvalidState`, and the
error propagated out of the host runner — the runner task logged
`BLE: host runner error`, re-initialized the host, and dropped *all* links,
including the split link between the halves.  `pairing_sm_for` now only returns
an *active* pairing (`result().is_none()`); encryption events for a finished
pairing fall back to the bonded-encryption path.  Patch 3's stray-SMP check was
also fixed to snapshot `active_before` instead of inspecting the state after the
handler had already changed it to `Error(InvalidState)`.

## 7. Unmatched LTK request gets a negative reply (`src/lib.rs`, `src/connection_manager.rs`)

Backport of upstream 34fafd2 (`fix(security): answer an unmatched LTK request
with a negative reply`).  Without a reply the peer only learns the key is gone
when encryption times out (and the old code tore the link down); a negative
reply fails it immediately with PIN/Key Missing and keeps the link, so a central
with a stale bond can re-pair on the same connection.  `SecurityCmds` now also
requires `ControllerCmdSync<LeLongTermKeyRequestNegativeReply>` (nrf-sdc 0.4
implements it).

## 7b. Disconnection errors release the slot locally (`src/host.rs`, `src/connection_manager.rs`)

Backport of upstream 04721cb (`fix(host): handle disconnection errors and
prevent connection handle recycling conflicts`), extended to treat *any* HCI
error on `Disconnect` as a forced local disconnect rather than returning out of
`ControlRunner::run`.  Previously a refused disconnect (e.g. `Command Disallowed`
while the controller was still busy) returned `Err` from the runner task, which
our loop restarted with a full controller reset (see patch 8).  `DisconnectRequest::confirm(force)`
now calls `ConnectionStorage::disconnect` directly when the link is gone.

## 8. A host-runner restart clears the host-side state (`src/host.rs`, `src/connection_manager.rs`, `src/security_manager/mod.rs`)

`ControlRunner::run` issues an HCI `Reset` on every entry, so restarting the
runner after an error resets the controller.  The host-side connection slots were
never cleared, though: they stayed `Connected` with their old tasks holding
references, and every later connection failed with `[link][connect] no available
slot found for handle ...` — a dead keyboard until the next System OFF.  On
entry `ControlRunner::run` now calls `ConnectionManager::reset_all()`: every
non-empty slot is moved to `Disconnected` (with a `Disconnected` event sent so
its task unwinds), any pairing state machine is dropped, and the advertising /
connect / scan command states are cancelled.  `fw/src/ble.rs` also no longer
tears a connection down on a transient notification failure before encryption
(that failure was what triggered the runner error after wake), and logs the
actual runner error.
