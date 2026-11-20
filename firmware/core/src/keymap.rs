//! Which table a physical key maps to, how the thumb keys behave, and which
//! mode the engine runs in.

use crate::tables::{self, HandTable};

/// Matrix dimensions of one half (the PCB is 4 rows x 5 columns).
pub const ROWS: usize = 4;
pub const COLS: usize = 5;
/// Keys wired on one half: 15 alpha keys + 3 thumbs.
pub const NKEYS: usize = ROWS * COLS;

/// Which half of the keyboard this is.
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
    /// The table one hand uses for this layer (faithful Miryoku: both hands
    /// have their own content on every layer).
    pub fn hand_table(self, side: Side) -> &'static HandTable {
        match (self, side) {
            (Layer::Base, Side::Left) => &tables::BASE_LEFT,
            (Layer::Base, Side::Right) => &tables::BASE_RIGHT,
            (Layer::Button, Side::Left) => &tables::BUTTON_LEFT,
            (Layer::Button, Side::Right) => &tables::BUTTON_RIGHT,
            (Layer::Nav, Side::Left) => &tables::NAV_LEFT,
            (Layer::Nav, Side::Right) => &tables::NAV_RIGHT,
            (Layer::Mouse, Side::Left) => &tables::MOUSE_LEFT,
            (Layer::Mouse, Side::Right) => &tables::MOUSE_RIGHT,
            (Layer::Media, Side::Left) => &tables::MEDIA_LEFT,
            (Layer::Media, Side::Right) => &tables::MEDIA_RIGHT,
            (Layer::Num, Side::Left) => &tables::NUM_LEFT,
            (Layer::Num, Side::Right) => &tables::NUM_RIGHT,
            (Layer::Sym, Side::Left) => &tables::SYM_LEFT,
            (Layer::Sym, Side::Right) => &tables::SYM_RIGHT,
            (Layer::Fun, Side::Left) => &tables::FUN_LEFT,
            (Layer::Fun, Side::Right) => &tables::FUN_RIGHT,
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

/// True for the three thumb positions in the matrix.
pub const fn is_thumb(row: usize, col: usize) -> bool {
    row == 3 && col >= 2 && col <= 4
}

/// Index into [`THUMB_COLS`] / [`THUMB_TAP`] of a thumb column.
pub const fn thumb_index(col: usize) -> usize {
    col - 2
}
