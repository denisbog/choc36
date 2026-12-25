//! Actions stored in the keymap tables, and the small `const fn` helpers the
//! generated tables use to spell them out.

use crate::keymap::Layer;

/// Modifier bits, matching the HID keyboard report.
pub const MOD_LCTRL: u8 = 1 << 0;
pub const MOD_LSFT: u8 = 1 << 1;
pub const MOD_LALT: u8 = 1 << 2;
pub const MOD_LGUI: u8 = 1 << 3;
pub const MOD_RCTRL: u8 = 1 << 4;
pub const MOD_RSFT: u8 = 1 << 5;
pub const MOD_RALT: u8 = 1 << 6;
pub const MOD_RGUI: u8 = 1 << 7;

/// Mouse actions used by the Miryoku "Mouse" layer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MouseAction {
    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    WheelLeft,
    WheelRight,
    WheelUp,
    WheelDown,
    /// 1 = left, 2 = right, 3 = middle.
    Btn(u8),
}

/// What one key does on one layer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// No function (Miryoku `U_NA`, `U_NU`, RGB/BLE keys, unimplemented extras).
    None,
    /// A key press, optionally with implicit modifiers (`&kp COLON` = shift+semi).
    Key { mods: u8, usage: u8 },
    /// A modifier held on its own (`&kp LGUI`).
    Mod(u8),
    /// Dual function: hold `mods`, tap `usage`.
    Mt { mods: u8, usage: u8 },
    /// Dual function: hold `layer`, tap `usage`.
    Lt { layer: Layer, usage: u8 },
    /// Layer held while the key is down (`&mo`, `&u_to_*`).
    Layer(Layer),
    /// Enter the UF2/DFU bootloader (Adafruit nRF52 bootloader).
    Bootloader,
    /// Select where HID reports go: the USB host or a paired BLE host (main
    /// half, multi-host): not a HID action, the firmware picks it up like
    /// [`Action::Bootloader`] and reroutes reports.
    SelectOutput(Output),
    /// Mouse movement / wheel / button.
    Mouse(MouseAction),
    /// A HID Consumer Control usage (volume, transport), 16 bits: the consumer
    /// page has no place in a keyboard report, so these go in their own report.
    Consumer(u16),
}

// ---------------------------------------------------------------- helpers

pub const fn k(usage: u8) -> Action {
    Action::Key { mods: 0, usage }
}

/// A key that needs shift (`&kp COLON` and friends).
pub const fn sk(usage: u8) -> Action {
    Action::Key { mods: MOD_LSFT, usage }
}

/// A key that needs ctrl (`<ctrl>+<ins>` for copy).
pub const fn ck(usage: u8) -> Action {
    Action::Key { mods: MOD_LCTRL, usage }
}

/// Shift+key, spelled out for the paste/cut macros.
pub const fn ssk(usage: u8) -> Action {
    Action::Key { mods: MOD_LSFT, usage }
}

/// A bare modifier key.
pub const fn modk(mods: u8) -> Action {
    Action::Mod(mods)
}

/// A Consumer Control key (`&kp C_VOL_UP` and friends), e.g. `cons(0x00E9)`.
pub const fn cons(usage: u16) -> Action {
    Action::Consumer(usage)
}

pub const fn mt(mods: u8, usage: u8) -> Action {
    Action::Mt { mods, usage }
}

pub const fn lt(layer: Layer, usage: u8) -> Action {
    Action::Lt { layer, usage }
}

pub const fn lay(layer: Layer) -> Action {
    Action::Layer(layer)
}

pub const fn boot() -> Action {
    Action::Bootloader
}

/// Where HID reports go, selected explicitly with the Media-layer keys.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Output {
    /// The USB host.
    Usb,
    /// Paired BLE host `n` (1 or 2).
    Pair(u8),
}

/// Route HID reports to the USB host (see [`Action::SelectOutput`]).
pub const fn out_usb() -> Action {
    Action::SelectOutput(Output::Usb)
}

/// Route HID reports to paired BLE host 1 (see [`Action::SelectOutput`]).
pub const fn pair1() -> Action {
    Action::SelectOutput(Output::Pair(1))
}

/// Route HID reports to paired BLE host 2 (see [`Action::SelectOutput`]).
pub const fn pair2() -> Action {
    Action::SelectOutput(Output::Pair(2))
}

pub const fn none() -> Action {
    Action::None
}

pub const fn mse(m: MouseAction) -> Action {
    Action::Mouse(m)
}
