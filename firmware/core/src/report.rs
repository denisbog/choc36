//! HID reports and the report descriptor (one HID interface, three report IDs:
//! keyboard 1, mouse 2, consumer control 3).

/// Keyboard input report (report ID 1).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct KeyboardReport {
    /// Modifier bitmap, see [`crate::action::MOD_LCTRL`] and friends.
    pub mods: u8,
    /// Up to six simultaneously pressed HID usages.
    pub keys: [u8; 6],
}

/// Mouse input report (report ID 2).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct MouseReport {
    /// 1 = left, 2 = right, 4 = middle.
    pub buttons: u8,
    pub dx: i8,
    pub dy: i8,
    pub wheel: i8,
}

/// Consumer Control report (report ID 3): volume and transport keys.
///
/// These usages live on usage page 0x0C, so they cannot be carried in the
/// keyboard report at all -- sending 0xE9 as a "keyboard usage" is simply an
/// unknown key as far as the host is concerned, which is why volume up/down did
/// nothing before this report existed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ConsumerReport {
    /// Consumer page usage, 0 = nothing pressed.
    pub usage: u16,
}

/// A report to be written to the HID interrupt endpoint.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Report {
    Keyboard(KeyboardReport),
    Mouse(MouseReport),
    Consumer(ConsumerReport),
}

impl KeyboardReport {
    pub const ID: u8 = 1;

    /// `[report id, mods, reserved, key1..key6]`
    pub const fn to_bytes(&self) -> [u8; 9] {
        [
            Self::ID,
            self.mods,
            0,
            self.keys[0],
            self.keys[1],
            self.keys[2],
            self.keys[3],
            self.keys[4],
            self.keys[5],
        ]
    }

    /// Report payload without the report ID, as GATT (HOGP) carries it.
    pub const fn to_payload(&self) -> [u8; 8] {
        [
            self.mods,
            0, // reserved byte, as in the USB report
            self.keys[0],
            self.keys[1],
            self.keys[2],
            self.keys[3],
            self.keys[4],
            self.keys[5],
        ]
    }

    /// True if no key and no modifier is pressed.
    pub fn is_empty(&self) -> bool {
        self.mods == 0 && self.keys == [0; 6]
    }
}

impl ConsumerReport {
    pub const ID: u8 = 3;

    /// Report payload without the report ID (GATT/HOGP).
    pub const fn to_payload(&self) -> [u8; 2] {
        self.usage.to_le_bytes()
    }

    /// `[report id, usage_lo, usage_hi]`
    pub const fn to_bytes(&self) -> [u8; 3] {
        [Self::ID, self.usage as u8, (self.usage >> 8) as u8]
    }

    /// True if no consumer key is pressed.
    pub fn is_empty(&self) -> bool {
        self.usage == 0
    }
}

impl MouseReport {
    pub const ID: u8 = 2;

    /// Mouse report payload without the report ID (GATT/HOGP).
    pub const fn to_payload(&self) -> [u8; 4] {
        [self.buttons, self.dx as u8, self.dy as u8, self.wheel as u8]
    }

    /// `[report id, buttons, dx, dy, wheel]`
    pub const fn to_bytes(&self) -> [u8; 5] {
        [
            Self::ID,
            self.buttons,
            self.dx as u8,
            self.dy as u8,
            self.wheel as u8,
        ]
    }
}

/// HID report descriptor: keyboard (report ID 1) + mouse (report ID 2).
pub const REPORT_DESCRIPTOR: &[u8] = &[
    // ---- keyboard
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x06, // Usage (Keyboard)
    0xA1, 0x01, // Collection (Application)
    0x85, KeyboardReport::ID, //   Report ID (1)
    0x05, 0x07, //   Usage Page (Keyboard/Keypad)
    0x19, 0xE0, //   Usage Minimum (Keyboard Left Control)
    0x29, 0xE7, //   Usage Maximum (Keyboard Right GUI)
    0x15, 0x00, //   Logical Minimum (0)
    0x25, 0x01, //   Logical Maximum (1)
    0x75, 0x01, //   Report Size (1)
    0x95, 0x08, //   Report Count (8)
    0x81, 0x02, //   Input (Data, Variable, Absolute) -- modifiers
    0x95, 0x01, //   Report Count (1)
    0x75, 0x08, //   Report Size (8)
    0x81, 0x01, //   Input (Constant) -- reserved byte
    0x95, 0x06, //   Report Count (6)
    0x75, 0x08, //   Report Size (8)
    0x15, 0x00, //   Logical Minimum (0)
    0x26, 0xFF, 0x00, // Logical Maximum (255)
    0x05, 0x07, //   Usage Page (Keyboard/Keypad)
    0x19, 0x00, //   Usage Minimum (0)
    0x2A, 0xFF, 0x00, // Usage Maximum (255) -- includes Undo/Cut/Copy/Paste/Mute
    0x81, 0x00, //   Input (Data, Array) -- six keycodes
    0x05, 0x08, //   Usage Page (LEDs)
    0x19, 0x01, //   Usage Minimum (Num Lock)
    0x29, 0x05, //   Usage Maximum (Kana)
    0x95, 0x05, //   Report Count (5)
    0x75, 0x01, //   Report Size (1)
    0x91, 0x02, //   Output (Data, Variable, Absolute) -- the host's LED state
    0x95, 0x01, //   Report Count (1)
    0x75, 0x03, //   Report Size (3)
    0x91, 0x01, //   Output (Constant) -- padding, one byte as in the USB report
    0xC0, // End Collection
    // ---- mouse
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x02, // Usage (Mouse)
    0xA1, 0x01, // Collection (Application)
    0x85, MouseReport::ID, //   Report ID (2)
    0x09, 0x01, //   Usage (Pointer)
    0xA1, 0x00, //   Collection (Physical)
    0x05, 0x09, //     Usage Page (Button)
    0x19, 0x01, //     Usage Minimum (1)
    0x29, 0x03, //     Usage Maximum (3)
    0x15, 0x00, //     Logical Minimum (0)
    0x25, 0x01, //     Logical Maximum (1)
    0x95, 0x03, //     Report Count (3)
    0x75, 0x01, //     Report Size (1)
    0x81, 0x02, //     Input (Data, Variable, Absolute) -- buttons
    0x95, 0x01, //     Report Count (1)
    0x75, 0x05, //     Report Size (5)
    0x81, 0x03, //     Input (Constant) -- padding
    0x05, 0x01, //     Usage Page (Generic Desktop)
    0x09, 0x30, //     Usage (X)
    0x09, 0x31, //     Usage (Y)
    0x09, 0x38, //     Usage (Wheel)
    0x15, 0x81, //     Logical Minimum (-127)
    0x25, 0x7F, //     Logical Maximum (127)
    0x75, 0x08, //     Report Size (8)
    0x95, 0x03, //     Report Count (3)
    0x81, 0x06, //     Input (Data, Variable, Relative)
    0xC0, //   End Collection
    0xC0, // End Collection
    // ---- consumer control (volume, transport)
    0x05, 0x0C, // Usage Page (Consumer)
    0x09, 0x01, // Usage (Consumer Control)
    0xA1, 0x01, // Collection (Application)
    0x85, ConsumerReport::ID, //   Report ID (3)
    0x15, 0x00, //   Logical Minimum (0)
    0x26, 0xFF, 0x03, // Logical Maximum (0x3FF)
    0x19, 0x00, //   Usage Minimum (0)
    0x2A, 0xFF, 0x03, // Usage Maximum (0x3FF)
    0x75, 0x10, //   Report Size (16)
    0x95, 0x01, //   Report Count (1)
    0x81, 0x00, //   Input (Data, Array)
    0xC0, // End Collection
];

/// Length of [`REPORT_DESCRIPTOR`].
pub const HID_DESCRIPTOR_LEN: usize = REPORT_DESCRIPTOR.len();

/// The report descriptor as an array, for GATT attributes that need a size at
/// compile time (the USB path uses the slice).
pub const HID_DESCRIPTOR: [u8; HID_DESCRIPTOR_LEN] = {
    let mut out = [0u8; HID_DESCRIPTOR_LEN];
    let mut i = 0;
    while i < HID_DESCRIPTOR_LEN {
        out[i] = REPORT_DESCRIPTOR[i];
        i += 1;
    }
    out
};
