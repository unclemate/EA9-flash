//! The cfg flash region codec.  Row layout (src/cfg.h in the firmware):
//! 256 bytes = 64 words, `[type, v, v]` (or `[type, v1, v1, v2, v2]` for
//! the two-value form); a record is valid only when the copies agree, so a
//! torn write reads as "not set".  Unknown row types are carried verbatim
//! and never interpreted -- LEN2 was rekeyed once already precisely so an
//! old index is not re-read under a new meaning.

use crate::error::{Error, Result};
use crate::lens_table::FOCALS;

pub const ROW_WORDS: usize = 64;
pub const ROW_BYTES: usize = ROW_WORDS * 4;
pub const REGION_BYTES: usize = 16 * ROW_BYTES;

pub const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | (b as u32) << 8 | (c as u32) << 16 | (d as u32) << 24
}

pub const T_HOME: u32 = fourcc(b'H', b'O', b'M', b'E');
pub const T_LENS: u32 = fourcc(b'L', b'E', b'N', b'2');
pub const T_HW: u32 = fourcc(b'H', b'W', b'V', b'2');
pub const T_CAL: u32 = fourcc(b'C', b'A', b'L', b'2');
pub const T_CALRES: u32 = fourcc(b'C', b'A', b'L', b'R');

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CfgValue {
    U32(u32),
    Pair(u32, u32),
    Journal(Vec<(u16, u16)>),
    Raw(Vec<u8>),
}

fn word(row: &[u8; ROW_BYTES], idx: usize) -> u32 {
    u32::from_le_bytes(row[idx * 4..idx * 4 + 4].try_into().unwrap())
}

fn is_blank(row: &[u8; ROW_BYTES]) -> bool {
    row.iter().all(|&b| b == 0xFF)
}

pub fn decode_row(row: &[u8; ROW_BYTES]) -> Option<(u32, CfgValue)> {
    if is_blank(row) {
        return None;
    }
    let t = word(row, 0);
    // Distinguish the single-value form [t,v,v] from the two-value form
    // [t,v1,v1,v2,v2] by word 3: blank there means single.  (Words 1 and 2
    // are both v1 copies, so equality between them can never discriminate.)
    if word(row, 3) == u32::MAX {
        let v = word(row, 1);
        if v == word(row, 2) {
            return Some((t, CfgValue::U32(v)));
        }
        return None;
    }
    let v1 = word(row, 1);
    let v2 = word(row, 3);
    if v1 == word(row, 2) && v2 == word(row, 4) {
        return Some((t, CfgValue::Pair(v1, v2)));
    }
    None
}

/// The CALR journal row has NO type word (cfg.c cfg_cal_put): entries of
/// two separate u32 words [focal, value] from word 0, latest wins.  A
/// torn entry (focal written, value not) reads as absent, like on device.
pub fn decode_journal_row(row: &[u8; ROW_BYTES]) -> CfgValue {
    let mut entries = Vec::new();
    let mut w = 0;
    while w + 2 <= ROW_WORDS {
        let focal = word(row, w);
        let value = word(row, w + 1);
        if focal == u32::MAX {
            break;
        }
        if value != u32::MAX {
            entries.push((focal as u16, value as u16));
        }
        w += 2;
    }
    CfgValue::Journal(entries)
}

/// The fixed slot assignment (src/cfg.h): rows 0 unused (an old HOME),
/// 1 LENS, 2 HOME, 3 HW, 4 CAL (sweep in flight), 5 CALR (journal).
pub const SLOT_LENS: usize = 1;
pub const SLOT_HW: usize = 3;
pub const SLOT_CAL: usize = 4;
pub const SLOT_CALR: usize = 5;

pub fn decode_region(region: &[u8; REGION_BYTES]) -> Vec<(u32, CfgValue, usize)> {
    let mut out = Vec::new();
    for slot in 0..16 {
        let mut row = [0xFF; ROW_BYTES];
        row.copy_from_slice(&region[slot * ROW_BYTES..(slot + 1) * ROW_BYTES]);
        if is_blank(&row) {
            continue;
        }
        // slot 5 is the journal: its word 0 is a focal, never a fourcc --
        // decoding it through decode_row would invent a record.
        if slot == SLOT_CALR {
            out.push((T_CALRES, decode_journal_row(&row), slot));
            continue;
        }
        if let Some((t, v)) = decode_row(&row) {
            out.push((t, v, slot));
        }
    }
    out
}

fn row_from_words(words: &[u32]) -> [u8; ROW_BYTES] {
    let mut row = [0xFF; ROW_BYTES];
    for (i, &w) in words.iter().enumerate() {
        row[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    row
}

pub fn encode_row_u32(t: u32, v: u32) -> [u8; ROW_BYTES] {
    row_from_words(&[t, v, v])
}

pub fn encode_row_pair(t: u32, v1: u32, v2: u32) -> [u8; ROW_BYTES] {
    row_from_words(&[t, v1, v1, v2, v2])
}

/// The journal row, in the firmware's word layout (cfg_cal_put): 16 append
/// slots of two u32 words {focal, value} from word 0, no type word, latest
/// wins.  Manual writes are bounded to the firmware's table and value
/// range -- the device clamps exit-pupil sweeps to 200..=4095.
pub fn encode_calr(entries: &[(u16, u16)]) -> Result<[u8; ROW_BYTES]> {
    if entries.len() > 16 {
        return Err(Error::Refused(format!(
            "{} journal entries exceed the 16-entry row",
            entries.len()
        )));
    }
    for &(focal, value) in entries {
        if !FOCALS.contains(&focal) {
            return Err(Error::Refused(format!(
                "focal {} is not a lens-table focal",
                focal
            )));
        }
        if !(200..=4095).contains(&value) {
            return Err(Error::Refused(format!(
                "exit-pupil value {} outside 200..4095",
                value
            )));
        }
    }
    let mut words = Vec::with_capacity(entries.len() * 2);
    for &(focal, value) in entries {
        words.push(focal as u32);
        words.push(value as u32);
    }
    Ok(row_from_words(&words))
}

pub fn journal_get(entries: &[(u16, u16)], focal: u16) -> Option<u16> {
    entries
        .iter()
        .rev()
        .find(|&&(f, _)| f == focal)
        .map(|&(_, v)| v)
}

/// New cfg region: unchanged slots byte-identical, changed slots replaced
/// by slot index.  This is how calibration survives a parameter write.
pub fn carry_verbatim(
    region: &[u8; REGION_BYTES],
    changed: &[(usize, [u8; ROW_BYTES])],
) -> [u8; REGION_BYTES] {
    let mut out = *region;
    for &(slot, row) in changed {
        out[slot * ROW_BYTES..(slot + 1) * ROW_BYTES].copy_from_slice(&row);
    }
    out
}
