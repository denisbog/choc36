//! Which table a physical key maps to, and how the three thumb keys behave.

use crate::tables::{self, HandTable};

/// Matrix dimensions of one half (the PCB is 4 rows x 5 columns).
pub const ROWS: usize = 4;
pub const COLS: usize = 5;
/// Keys wired on the PCB: 15 alpha keys + 3 thumbs.
pub const NKEYS: usize = ROWS * COLS;

/// Which half of the keyboard this firmware is built for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left = 0,
    Right = 1,
}

/// The Miryoku layers implemented by this firmware.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layer {
    Base,
    Nav,
    Mouse,
    Media,
    Num,
    Sym,
    Fun,
    Button,
}

impl Layer {
    /// Hand table used to render this layer on a half.
    /// Hand table used to render this layer on a half.
    ///
    /// The *base* and *button* layers are symmetric (both hands have the same
    /// keys), the other layers only define functions for one hand in Miryoku:
    /// `Nav`/`Mouse`/`Media` live on the right hand, `Num`/`Sym`/`Fun` on the
    /// left.  A single half shows the hand that carries the functions, so both
    /// halves type the same thing.
    pub fn table(self, side: Side) -> &'static HandTable {
        match (self, side) {
            (Layer::Base, Side::Left) => &tables::BASE_LEFT,
            (Layer::Base, Side::Right) => &tables::BASE_RIGHT,
            (Layer::Button, Side::Left) => &tables::BUTTON_LEFT,
            (Layer::Button, Side::Right) => &tables::BUTTON_RIGHT,
            (Layer::Nav, _) => &tables::NAV_RIGHT,
            (Layer::Mouse, _) => &tables::MOUSE_RIGHT,
            (Layer::Media, _) => &tables::MEDIA_RIGHT,
            (Layer::Num, _) => &tables::NUM_LEFT,
            (Layer::Sym, _) => &tables::SYM_LEFT,
            (Layer::Fun, _) => &tables::FUN_LEFT,
        }
    }
}


/// Thumb keys, in matrix column order (2 = outermost, 4 = innermost).
pub const THUMB_COLS: [usize; 3] = [2, 3, 4];

/// Tap function of each thumb key, outer -> inner.  These are Miryoku's base
/// thumb keys: `Esc`/`Spc`/`Tab` on the left, `Del`/`Bspc`/`Ret` on the right.
pub const THUMB_TAP: [[u8; 3]; 2] = [
    [0x29, 0x2C, 0x2B], // left
    [0x4C, 0x2A, 0x28], // right
];

/// Layer held by each thumb key (outer -> inner) while no layer is active.
///
/// This is the one deliberate deviation from Miryoku: on a single half the
/// thumb assignments of both hands are merged so that either half can reach
/// navigation, numbers and symbols.  Miryoku puts `Media`/`Nav`/`Mouse` on the
/// left thumb cluster and `Fun`/`Num`/`Sym` on the right; here both halves use
/// `Sym`/`Nav`/`Num`.
pub const THUMB_LAYER: [Layer; 3] = [Layer::Sym, Layer::Nav, Layer::Num];

/// Layer held by each thumb key while the `Button` layer is held, giving access
/// to the remaining Miryoku layers (`Fun`, `Media`, `Mouse`).
pub const THUMB_LAYER_BUTTON: [Layer; 3] = [Layer::Mouse, Layer::Media, Layer::Fun];

/// True for the three thumb positions in the matrix.
pub const fn is_thumb(row: usize, col: usize) -> bool {
    row == 3 && col >= 2 && col <= 4
}

/// Index into [`THUMB_COLS`] / [`THUMB_TAP`] of a thumb column.
pub const fn thumb_index(col: usize) -> usize {
    col - 2
}
