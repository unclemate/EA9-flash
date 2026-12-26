//! The cfg flash region codec.  Row layout (src/cfg.h in the firmware):
//! 256 bytes = 64 words, `[type, v, v]` (or `[type, v1, v1, v2, v2]` for
//! the two-value form); a record is valid only when the copies agree, so a
//! torn write reads as "not set".  Unknown row types are carried verbatim
//! and never interpreted -- LEN2 was rekeyed once already precisely so an
//! old index is not re-read under a new meaning.

use crate::error::{Error, Result};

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
pub const T_NAME: u32 = fourcc(b'N', b'A', b'M', b'2');
pub const T_SCALE: u32 = fourcc(b'D', b'F', b'S', b'2');

/// The gesture-disable bits in the HW record (mirrors src/cfg.h): a set
/// bit turns that dial gesture off; absent/0 means enabled.
pub const HW_GESTURE_INF_OFF: u32 = 1 << 11;
pub const HW_GESTURE_MACRO_OFF: u32 = 1 << 12;
pub const HW_GESTURE_IDENTITY_OFF: u32 = 1 << 13;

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
/// A key-0 pair is the firmware's reset tombstone: never an entry, but it
/// must survive a decode-rewrite cycle, so it is carried back as the
/// first element -- encode_calr accepts it there and nowhere else.
pub fn decode_journal_row(row: &[u8; ROW_BYTES]) -> CfgValue {
    let mut entries = Vec::new();
    let mut tombstone = false;
    let mut w = 0;
    while w + 2 <= ROW_WORDS {
        let focal = word(row, w);
        let value = word(row, w + 1);
        if focal == u32::MAX {
            break;
        }
        // focal 0 is never a real entry (FOCALS start at 14); a blank
        // row reads as zeros, and entries of zeros must not count toward
        // the journal or block a rewrite
        if focal == 0 {
            tombstone = true;
            w += 2;
            continue;
        }
        if value != u32::MAX {
            entries.push((focal as u16, value as u16));
        }
        w += 2;
    }
    if tombstone {
        entries.insert(0, (0, 0));
    }
    CfgValue::Journal(entries)
}

/// The fixed slot assignment (src/cfg.h): rows 0 unused (an old HOME),
/// 1 LENS, 2 HOME, 3 HW, 4 CAL (sweep in flight), 5 CALR (journal).
pub const SLOT_LENS: usize = 1;
pub const SLOT_HOME: usize = 2;
pub const SLOT_HW: usize = 3;
pub const SLOT_CAL: usize = 4;
pub const SLOT_CALR: usize = 5;

/// The per-focal lens names: rows 6..=14, each `[T_NAME, entry...]` with up
/// to three entries of 17 words -- the focal as u32, then 64 name bytes,
/// NUL-padded.  The firmware only reserves these rows (cfg.c refuses to
/// write them); the host composes and decodes them, like the rest of the
/// write-params path.  Writing a name needs an erase, so this is not an
/// append journal -- the whole region is rewritten by write_params anyway.
pub const SLOT_NAME_BASE: usize = 6;
pub const NAME_ROWS: usize = 9;
/// The host's per-focal one-shot defocus scales: row 15, `[DFS2,
/// {focal u32, scale u32} ...]` -- 27 entries fit in one row.  The
/// firmware only reads it (cfg.c cfg_scale_get); a scale of 0, an absent
/// entry or a blank row all mean "use the compiled-in scale table".
pub const SLOT_SCALE: usize = 15;
const NAME_ENTRIES_PER_ROW: usize = 3;
const NAME_ENTRY_WORDS: usize = 17; // focal word + 64 name bytes
pub const NAME_MAX: usize = (NAME_ENTRY_WORDS - 1) * 4 - 1; // 63, room for NUL

/// Scan the name rows: (focal, name) pairs, one entry per table preset.
pub fn decode_names(region: &[u8; REGION_BYTES]) -> Vec<(u16, String)> {
    let mut out = Vec::new();
    for slot in SLOT_NAME_BASE..SLOT_NAME_BASE + NAME_ROWS {
        let mut row = [0xFF; ROW_BYTES];
        row.copy_from_slice(&region[slot * ROW_BYTES..(slot + 1) * ROW_BYTES]);
        if word(&row, 0) != T_NAME {
            continue;
        }
        for e in 0..NAME_ENTRIES_PER_ROW {
            let base = 1 + e * NAME_ENTRY_WORDS;
            if base + NAME_ENTRY_WORDS > ROW_WORDS {
                break;
            }
            let focal = word(&row, base);
            if focal == u32::MAX {
                continue; // absent entry
            }
            let bytes = &row[(base + 1) * 4..(base + NAME_ENTRY_WORDS) * 4];
            let end = bytes.iter().position(|&b| b == 0 || b == 0xFF).unwrap_or(bytes.len());
            if end > 0 {
                out.push((focal as u16, String::from_utf8_lossy(&bytes[..end]).into_owned()));
            }
        }
    }
    out
}

/// The dial-code cfg key the firmware looks records up by: any dial code
/// the sidecar would patch into a table entry (av >= 4096, never the
/// f/1.2 hardware-switch code) -- the same rule `Sidecar::validate` uses.
pub fn valid_cfg_key(key: u16) -> bool {
    key >= 4096 && key != crate::lens_table::HW_SWITCH_AV
}

/// Encode the name rows for `entries` (the key is the table entry's
/// select_av, which the firmware's lookup uses; name at most NAME_MAX
/// bytes).  Returns (slot, row) pairs for rows 6..=14; rows
/// with no entries come back blank, so a removed name really disappears.
pub fn encode_names(entries: &[(u16, String)]) -> Result<Vec<(usize, [u8; ROW_BYTES])>> {
    let mut rows = vec![[0xFF; ROW_BYTES]; NAME_ROWS];
    for (key, name) in entries {
        if !valid_cfg_key(*key) {
            return Err(Error::Refused(format!(
                "key {key} is not a lens-table dial code (records are keyed by select_av)"
            )));
        }
        let bytes = name.as_bytes();
        if bytes.len() > NAME_MAX {
            return Err(Error::Refused(format!(
                "name of {} bytes exceeds the {}-byte limit",
                bytes.len(),
                NAME_MAX
            )));
        }
    }
    for (i, (focal, name)) in entries.iter().enumerate() {
        let r = i / NAME_ENTRIES_PER_ROW;
        let base = 1 + (i % NAME_ENTRIES_PER_ROW) * NAME_ENTRY_WORDS;
        rows[r][base * 4..base * 4 + 4].copy_from_slice(&(*focal as u32).to_le_bytes());
        let dst = &mut rows[r][(base + 1) * 4..(base + NAME_ENTRY_WORDS) * 4];
        dst[..name.len()].copy_from_slice(name.as_bytes());
        // trailing bytes stay 0xFF: NOR blank, reads as terminator
    }
    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(i, mut row)| {
            row[0..4].copy_from_slice(&T_NAME.to_le_bytes());
            (SLOT_NAME_BASE + i, row)
        })
        .collect())
}

/// Scan the scale row: (focal, scale) pairs, scales of 0 dropped -- they
/// mean "default", so the reader never sees them.
pub fn decode_scales(region: &[u8; REGION_BYTES]) -> Vec<(u16, u16)> {
    let mut row = [0xFF; ROW_BYTES];
    row.copy_from_slice(&region[SLOT_SCALE * ROW_BYTES..(SLOT_SCALE + 1) * ROW_BYTES]);
    if word(&row, 0) != T_SCALE {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut w = 1;
    while w + 2 <= ROW_WORDS {
        let focal = word(&row, w);
        let scale = word(&row, w + 1);
        if focal == u32::MAX {
            break;
        }
        if scale != u32::MAX && scale != 0 {
            out.push((focal as u16, scale as u16));
        }
        w += 2;
    }
    out
}

/// Encode the scale row for `entries` (each key must be a lens-table
/// dial code; no entries -- or every scale 0 -- come back as a blank
/// row, so a cleared scale really clears).
pub fn encode_scales(entries: &[(u16, u16)]) -> Result<[u8; ROW_BYTES]> {
    for &(key, _) in entries {
        if !valid_cfg_key(key) {
            return Err(Error::Refused(format!(
                "key {key} is not a lens-table dial code (records are keyed by select_av)"
            )));
        }
    }
    let mut row = [0xFF; ROW_BYTES];
    if entries.iter().any(|&(_, s)| s != 0) {
        row[0..4].copy_from_slice(&T_SCALE.to_le_bytes());
        for (i, &(focal, scale)) in entries.iter().enumerate() {
            let base = (1 + i * 2) * 4;
            row[base..base + 4].copy_from_slice(&(focal as u32).to_le_bytes());
            row[base + 4..base + 8].copy_from_slice(&(scale as u32).to_le_bytes());
        }
    }
    Ok(row)
}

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
        // name rows carry a different payload shape -- verify them by raw
        // bytes rather than pretending they are single-value records
        if slot >= SLOT_NAME_BASE && slot < SLOT_NAME_BASE + NAME_ROWS && word(&row, 0) == T_NAME {
            out.push((T_NAME, CfgValue::Raw(row.to_vec()), slot));
            continue;
        }
        // the scale row carries {focal, scale} pairs -- verify it by raw
        // bytes; decode_row would usually reject it (word 1 != word 2) and
        // a scale write would then escape verification entirely
        if slot == SLOT_SCALE && word(&row, 0) == T_SCALE {
            out.push((T_SCALE, CfgValue::Raw(row.to_vec()), slot));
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
/// wins.  Manual writes accept any positive value; the device's own
/// calibration sweeps clamp to 200..=4095.
pub fn encode_calr(entries: &[(u16, u16)]) -> Result<[u8; ROW_BYTES]> {
    if entries.len() > 16 {
        return Err(Error::Refused(format!(
            "{} journal entries exceed the 16-entry row",
            entries.len()
        )));
    }
    // the firmware's reset tombstone: exactly one leading pair, if present
    let had_tomb = entries.first() == Some(&(0, 0));
    if !had_tomb && entries.iter().any(|&e| e == (0, 0)) {
        return Err(Error::Refused(
            "a (0, 0) tombstone may only be the first entry".into(),
        ));
    }
    let body = if had_tomb { &entries[1..] } else { entries };
    if body.len() + usize::from(had_tomb) > 16 {
        return Err(Error::Refused(format!(
            "{} journal entries exceed the 16-entry row",
            body.len()
        )));
    }
    let mut words = Vec::with_capacity((body.len() + usize::from(had_tomb)) * 2);
    if had_tomb {
        words.push(0u32);
        words.push(0u32);
    }
    for &(focal, value) in body {
        if focal == 0 {
            return Err(Error::Refused(format!(
                "focal {} is not a usable lens-table key (0 is never real)",
                focal
            )));
        }
        if value == 0 {
            return Err(Error::Refused(format!(
                "exit-pupil value must be positive (got {value})"
            )));
        }
    }
    for &(focal, value) in body {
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

/// The in-flight exit-pupil sweep state, packed by the firmware
/// (lens_cal.c persist): v1 = focal | idx<<9 | qualified<<13 |
/// fresh<<14 | idle<<15 (5 bits) | best<<20 (12 bits); v2 = score (15
/// bits, 0x7FFF = none scored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalSweep {
    pub focal: u16,
    pub idx: u8,
    pub fresh: bool,
    pub idle: u8,
    pub best: u16,
    pub best_score: u16,
    pub qualified: bool,
}

pub fn decode_cal_sweep(v1: u32, v2: u32) -> CalSweep {
    CalSweep {
        focal: (v1 & 0x1FF) as u16,
        idx: ((v1 >> 9) & 0xF) as u8,
        qualified: (v1 >> 13) & 1 == 1,
        fresh: (v1 >> 14) & 1 == 1,
        idle: ((v1 >> 15) & 0x1F) as u8,
        best: ((v1 >> 20) & 0xFFF) as u16,
        best_score: (v2 & 0x7FFF) as u16,
    }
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
