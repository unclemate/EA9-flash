//! Constants defining the device's flash layout and the bootloader's HID
//! identity.  All addresses are measured facts about the LM-EA9 (see
//! docs/superpowers/2026-12-08-rust-installer-design.md); the
//! `CFG_BASE - APP_BASE` smoke test in lib.rs guards the one subtraction a
//! review once saw mis-commented.

pub const APP_BASE: u32 = 0x5000;
pub const CFG_BASE: u32 = 0x1C000;
pub const CFG_LEN: u32 = 0x1000;
/// The firmware's diagnostic trail (debug builds only): 4 slots of 0x800
/// bytes at DIAG_BASE, then a 0x100 boot-tally row that never gets erased.
/// A release build never writes here, so any non-0xFF byte in the tally row
/// says a debug build has run on this device.
pub const DIAG_BASE: u32 = 0x16000;
pub const DIAG_TALLY_BASE: u32 = 0x18000;
pub const DIAG_DUMP_LEN: usize = 0x2100;
/// The app portion of a pseudo-image must stay below the cfg base.
pub const APP_MAX: usize = (CFG_BASE - APP_BASE) as usize;
/// The stock 1.8.0 app window 0x5000..0x1FE00, as shipped by Techart (its
/// version metadata sits at the tail).  Stock code legitimately lives
/// across our CFG_BASE, so the raw/stock flash path bounds images by this
/// span instead of APP_MAX.
pub const STOCK_APP_SPAN: usize = (0x1FE00 - APP_BASE) as usize;
pub const VID: u16 = 0x0483;
pub const PID: u16 = 0x575A;
/// Every protocol frame starts with this magic; replies validate it, READ
/// replies do not (they are raw flash bytes).
pub const MAGIC: [u8; 4] = [0x95, 0x27, 0x68, 0x18];
pub const PAGE: usize = 64;
