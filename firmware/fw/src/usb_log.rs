//! defmt logging over the USB CDC-ACM serial interface.
//!
//! The half is already a USB device (HID); this adds a second, CDC-ACM
//! interface that carries the defmt frames verbatim, so the firmware can be
//! debugged with nothing but the USB cable:
//!
//! ```sh
//! ls -l /dev/serial/by-id/         # …/usb-choc36_choc36_keyboard__right__0001-if01
//! defmt-print -e target/thumbv7em-none-eabihf/release/choc36-fw \
//!     serial --path /dev/ttyACM1
//! ```
//!
//! `defmt-print` needs the ELF of the running image: it decodes the interned
//! format strings that the frames only reference by index.
//!
//! Design constraints that shaped this module:
//!
//! * The logger runs in whatever context called it — thread mode, or an
//!   interrupt for the fault/panic path — so [`Logger::write`] must never
//!   block.  Frames are therefore *copied* into a queue (with a critical
//!   section and `try_send`) and a task drains the queue into the endpoint.
//!   When no host has the port open the queue fills up and frames are
//!   dropped; logging can never stall the matrix scan or the HID path.
//! * One defmt frame may arrive in several `write` calls, and rzcobs codes the
//!   bytes in the callback, so the encoder is driven per frame
//!   (`start_frame` … `end_frame`) with the encoded bytes accumulated in a
//!   fixed buffer.  A frame that would not fit is dropped whole: a truncated
//!   frame is not decodable.
//! * The panic handler still cannot get anything out (it resets into the
//!   bootloader immediately); use `probe-rs` + `FAULT_PC`/`FAULT_LR` for
//!   crash post-mortems.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use defmt::Logger;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_usb::class::cdc_acm::Sender;
use embassy_usb::driver::Driver;

/// Largest encoded frame kept; longer ones are dropped.
const FRAME_MAX: usize = 128;
/// Queue depth (frames); ~4 KB of RAM.
const QUEUE_DEPTH: usize = 32;

#[derive(Clone, Copy)]
struct Frame {
    buf: [u8; FRAME_MAX],
    /// Encoded length, or `u8::MAX` when the frame overflowed and must be
    /// dropped instead of sent truncated.
    len: u8,
}

const DROPPED: u8 = u8::MAX;

static QUEUE: Channel<CriticalSectionRawMutex, Frame, QUEUE_DEPTH> = Channel::new();

/// The defmt global logger.
#[defmt::global_logger]
struct UsbLogger;

struct Encoder {
    /// Set while a frame is being encoded (defmt requires exclusive access).
    taken: AtomicBool,
    /// Saved interrupt state, to leave the critical section again.
    cs_restore: UnsafeCell<critical_section::RestoreState>,
    encoder: UnsafeCell<defmt::Encoder>,
    frame: UnsafeCell<Frame>,
}

// Safety: everything inside is only touched while the critical section taken in
// `acquire` is held, which serialises all execution contexts.
unsafe impl Sync for Encoder {}

static STATE: Encoder = Encoder {
    taken: AtomicBool::new(false),
    cs_restore: UnsafeCell::new(critical_section::RestoreState::invalid()),
    encoder: UnsafeCell::new(defmt::Encoder::new()),
    frame: UnsafeCell::new(Frame {
        buf: [0; FRAME_MAX],
        len: 0,
    }),
};

impl Encoder {
    fn acquire(&self) {
        // Safety: paired with `release`, which restores the interrupt state.
        let restore = unsafe { critical_section::acquire() };

        if self.taken.load(Ordering::Relaxed) {
            panic!("defmt logger taken reentrantly");
        }
        self.taken.store(true, Ordering::Relaxed);

        unsafe {
            self.cs_restore.get().write(restore);
            (*self.frame.get()).len = 0;
            (*self.encoder.get()).start_frame(Self::append);
        }
    }

    /// Append encoder output to the current frame (called from the encoder).
    fn append(bytes: &[u8]) {
        // Safety: called with the critical section held by `acquire`.
        let frame = unsafe { &mut *STATE.frame.get() };
        let len = frame.len as usize;
        if len == DROPPED as usize {
            return; // already too long, discard the rest
        }
        if len + bytes.len() > FRAME_MAX {
            frame.len = DROPPED;
            return;
        }
        frame.buf[len..len + bytes.len()].copy_from_slice(bytes);
        frame.len = (len + bytes.len()) as u8;
    }

    /// Safety: only with the critical section held (after `acquire`).
    unsafe fn write(&self, bytes: &[u8]) {
        unsafe { (*self.encoder.get()).write(bytes, Self::append) };
    }

    unsafe fn release(&self) {
        if !self.taken.load(Ordering::Relaxed) {
            panic!("defmt release out of context");
        }

        unsafe {
            (*self.encoder.get()).end_frame(Self::append);
            let frame = *self.frame.get();
            if frame.len != DROPPED && frame.len != 0 {
                // Dropped when the queue is full (host not reading).
                QUEUE.try_send(frame).ok();
            }
            let restore = self.cs_restore.get().read();
            self.taken.store(false, Ordering::Relaxed);
            critical_section::release(restore);
        }
    }
}

unsafe impl Logger for UsbLogger {
    fn acquire() {
        STATE.acquire();
    }

    unsafe fn write(bytes: &[u8]) {
        unsafe { STATE.write(bytes) }
    }

    unsafe fn release() {
        unsafe { STATE.release() }
    }

    unsafe fn flush() {
        // Nothing to do: frames are handed to the queue, the task owns the
        // endpoint.  Flushing here would have to block.
    }
}

/// Drain queued frames into the CDC-ACM IN endpoint.
pub async fn run<'d, D: Driver<'d>>(tx: Sender<'d, D>) {
    let mut tx = tx;
    let packet = tx.max_packet_size() as usize;
    loop {
        tx.wait_connection().await;
        loop {
            let frame = QUEUE.receive().await;
            let len = frame.len as usize;
            let mut off = 0;
            let mut lost = false;
            while off < len {
                let end = (off + packet).min(len);
                // A host that opened the port but stopped reading would block
                // here forever, and then no further logs would ever appear.
                // Give up on the frame instead: the next one is dropped by the
                // queue if the port is really gone.
                match embassy_time::with_timeout(
                    embassy_time::Duration::from_millis(250),
                    tx.write_packet(&frame.buf[off..end]),
                )
                .await
                {
                    Ok(Ok(())) => off = end,
                    Ok(Err(_)) => {
                        lost = true; // endpoint disabled
                        break;
                    }
                    Err(_) => {
                        // Timed out: drop the rest of this frame.
                        defmt::debug!("log: host is not draining the serial port");
                        break;
                    }
                }
            }
            if lost {
                break; // wait for the host to come back
            }
        }
    }
}
