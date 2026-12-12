//! Miryoku keymap engine for one half of the 3x5+3 split Choc keyboard.
//!
//! The crate is `no_std` and allocation free; it only contains the pure logic
//! (keymap tables, layer stack, tap-hold decisions and HID report building) so
//! that it can be unit tested on the host.
//!
//! # Layout view of a single half
//!
//! A half has 15 alpha keys (3 rows x 5 columns) and 3 thumb keys.  Miryoku
//! activates the layers of the *other* hand from a thumb, so a half on its own
//! would have no way to reach navigation or the numbers.  This firmware
//! therefore renders every layer as if both hands were present on the same
//! half: each layer view uses the hand table that carries that layer's
//! functions (see [`keymap::table`]), and both halves produce identical output.
//! See `firmware/README.md` for the resulting physical map.

#![cfg_attr(not(test), no_std)]

pub mod action;
pub mod engine;
pub mod keymap;
pub mod report;
pub mod tables;

pub use action::{Action, Output};
pub use engine::Engine;
pub use keymap::{Layer, Side};
pub use report::{KeyboardReport, MouseReport, Report};
