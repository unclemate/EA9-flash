//! The 27 focal-coded lens presets, as they sit inside a flashed app image
//! (generated into the firmware by gen_optical.py).  The table's structure
//! is verified before any byte of an image is patched or flashed: names are
//! only edited in place, so a mislocated table would corrupt an image.

use crate::error::{Error, Result};

/// Focal lengths in mm, one preset each, in dial order.
pub const FOCALS: [u16; 27] = [
    14, 15, 18, 21, 24, 25, 28, 32, 35, 40, 45, 50, 56, 60, 75, 85, 90, 100,
    105, 135, 140, 160, 180, 200, 220, 250, 280,
];

/// select_av u16 + focal_mm u16 + name[64] + optical[296].
pub const ENTRY_LEN: usize = 2 + 2 + 64 + 296;
const NAME_OFF: usize = 4;
const NAME_LEN: usize = 64;

/// The dial stop for focals whose nearest third stop of focal/10 is not the
/// stop the generator bound them to (gen_optical.py's STOP_OVERRIDE).
const STOP_OVERRIDES: [(u16, f64); 8] = [
    (15, 1.6),
    (21, 2.0),
    (24, 2.2),
    (60, 6.3),
    (75, 7.1),
    (85, 8.0),
    (105, 11.0),
    (135, 13.0),
];

/// The camera's one-shot hw-switch dial code (f/1.2): never a preset's AV.
pub const HW_SWITCH_AV: u16 = 0x10AA;

/// The camera's identity-toggle dial code (f/1.4, firmware 2.12.0): a shot
/// there flips the served identity surface (Wei-shen <-> stock) and
/// restarts.  The 14 mm preset sits on this code and is shadowed by the
/// firmware's intercept -- its table entry stays (indexes must not shift),
/// but the GUI hides the slot: it selects no lens.
pub const ID_SWITCH_AV: u16 = 0x1100;

/// The dial code (u16, 256 x AV + 4096) for the f-number `f`, snapped to
/// the nearest third stop -- the same formula `select_av` applies.
pub fn av_from_f_number(f: f64) -> u16 {
    if f <= 0.0 {
        return 0;
    }
    let n = (6.0 * f.log2()).round() as i32;
    (4096 + (256 * n) / 3) as u16
}

/// The f-number a dial code stands for -- `av_from_f_number`'s inverse on
/// the third-stop grid.  Codes below the grid come back as None.
pub fn f_number_from_av(av: u16) -> Option<f64> {
    if av < 4096 {
        return None;
    }
    let n = ((av - 4096) as f64 * 3.0 / 256.0).round();
    Some((n / 6.0).exp2())
}

/// The camera's dial code (u16, 256 x AV + 4096) for the preset bound to
/// `focal_mm`.  av = 4096 + (256*n)/3 truncated, n = round(6*log2(F)) for
/// the dial f-number F -- the third stop nearest focal / 10, or the
/// explicit override for the six focals that claim a different stop
/// (pinned element-wise by the AVS test vector from gen_optical.py).
pub fn select_av(focal_mm: u16) -> u16 {
    let f = STOP_OVERRIDES
        .iter()
        .find(|&&(k, _)| k == focal_mm)
        .map(|&(_, v)| v)
        .unwrap_or(focal_mm as f64 / 10.0);
    let n = (6.0 * f.log2()).round() as i32;
    (4096 + (256 * n) / 3) as u16
}

/// Scan for the 27-entry table.  The firmware image has exactly one run of
/// 27 consecutive entries whose (select_av, focal_mm) pairs match the
/// generated truth; zero or several runs is not an image we understand.
pub fn locate(app: &[u8]) -> Result<usize> {
    if app.len() < ENTRY_LEN * 27 {
        return Err(Error::BadImage(format!(
            "image is {} bytes, smaller than the 27-entry lens table",
            app.len()
        )));
    }
    let pairs_match = |off: usize| -> bool {
        for (i, &f) in FOCALS.iter().enumerate() {
            let e = off + i * ENTRY_LEN;
            let av = u16::from_le_bytes(app[e..e + 2].try_into().unwrap());
            let focal = u16::from_le_bytes(app[e + 2..e + 4].try_into().unwrap());
            if av != select_av(f) || focal != f {
                return false;
            }
        }
        true
    };
    let matches: Vec<usize> = (0..app.len() - ENTRY_LEN * 27 + 1)
        .step_by(2)
        .filter(|&off| pairs_match(off))
        .collect();
    match matches.len() {
        1 => Ok(matches[0]),
        n => Err(Error::BadImage(format!(
            "found {n} candidate lens tables in the image, expected exactly 1"
        ))),
    }
}

/// The device's live table, read straight from flash: 27 (select_av,
/// focal_mm) pairs, slot order.  Unlike `locate` (which only matches the
/// stock table), this parses a patched table too -- the host needs it to
/// key cfg name/scale lookups back to dial slots.
pub fn table_focals(table: &[u8]) -> Result<Vec<(u16, u16)>> {
    if table.len() < ENTRY_LEN * 27 {
        return Err(Error::BadImage(format!(
            "table read is {} bytes, smaller than the 27-entry lens table",
            table.len()
        )));
    }
    // hard-validate every entry: a desynced dump (replug transient) reads
    // garbage that must never become a journal key
    let mut out = Vec::with_capacity(27);
    for i in 0..27 {
        let e = i * ENTRY_LEN;
        let av = u16::from_le_bytes(table[e..e + 2].try_into().unwrap());
        let focal = u16::from_le_bytes(table[e + 2..e + 4].try_into().unwrap());
        if !(10..=1000).contains(&focal) || !(4096..=7000).contains(&av) {
            return Err(Error::BadImage(format!(
                "table entry {i} implausible: av {av} focal {focal} -- dump is garbage"
            )));
        }
        out.push((av, focal));
    }
    Ok(out)
}

/// Structural scan for the lens table in a flash window (e.g. the first
/// 64 KB of the app region read in short chunks): exactly one run of 27
/// consecutive plausible entries wins.  Unlike `locate` this works on a
/// PATCHED table, so the host needs no local image to find it.
pub fn scan(window: &[u8]) -> Result<Vec<(u16, u16)>> {
    if window.len() < ENTRY_LEN * 27 {
        return Err(Error::BadImage("flash window smaller than the table".into()));
    }
    let plausible = |off: usize| -> bool {
        for i in 0..27 {
            let e = off + i * ENTRY_LEN;
            let av = u16::from_le_bytes(window[e..e + 2].try_into().unwrap());
            let focal = u16::from_le_bytes(window[e + 2..e + 4].try_into().unwrap());
            if !(4096..=7000).contains(&av) || !(10..=1000).contains(&focal) {
                return false;
            }
            let name = &window[e + NAME_OFF..e + NAME_OFF + NAME_LEN];
            if name.iter().any(|&b| b != 0 && !(0x20..=0x7e).contains(&b)) {
                return false;
            }
        }
        true
    };
    let hits: Vec<usize> = (0..window.len() - ENTRY_LEN * 27 + 1)
        .step_by(4)
        .filter(|&off| plausible(off))
        .collect();
    match hits.len() {
        1 => Ok(table_focals(&window[hits[0]..])?),
        n => Err(Error::BadImage(format!(
            "lens table scan found {n} candidates, expected exactly 1"
        ))),
    }
}

/// The 27 preset names, NUL-trimmed.
pub fn names(app: &[u8], off: usize) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(27);
    for i in 0..27 {
        let start = off + i * ENTRY_LEN + NAME_OFF;
        let field = &app[start..start + NAME_LEN];
        let end = field.iter().position(|&b| b == 0).unwrap_or(NAME_LEN);
        out.push(String::from_utf8_lossy(&field[..end]).into_owned());
    }
    Ok(out)
}

/// Overwrite preset `idx`'s name in place: ASCII, at most 63 bytes,
/// NUL-padded -- same length, the layout never moves.
pub fn patch_name(app: &mut [u8], off: usize, idx: usize, name: &str) -> Result<()> {
    if idx >= 27 {
        return Err(Error::BadImage(format!("preset index {idx} out of range")));
    }
    if !name.is_ascii() || name.len() >= NAME_LEN {
        return Err(Error::BadImage(format!(
            "lens name must be ASCII and under {} bytes: {:?}",
            NAME_LEN, name
        )));
    }
    let start = off + idx * ENTRY_LEN + NAME_OFF;
    let field = &mut app[start..start + NAME_LEN];
    field.fill(0);
    field[..name.len()].copy_from_slice(name.as_bytes());
    Ok(())
}

/// Overwrite preset `idx`'s focal_mm in place -- same 2-byte slot, the
/// layout never moves.  10..=1000 mm; duplicates across slots are allowed.
pub fn patch_focal(app: &mut [u8], off: usize, idx: usize, focal_mm: u16) -> Result<()> {
    if idx >= 27 {
        return Err(Error::BadImage(format!("preset index {idx} out of range")));
    }
    if !(10..=1000).contains(&focal_mm) {
        return Err(Error::BadImage(format!(
            "focal {focal_mm} mm outside 10..=1000"
        )));
    }
    let start = off + idx * ENTRY_LEN + 2;
    app[start..start + 2].copy_from_slice(&focal_mm.to_le_bytes());
    Ok(())
}

/// Overwrite preset `idx`'s select_av in place.  Must stay a dial code
/// (>= 4096) and never claim the hw-switch stop.
pub fn patch_select_av(app: &mut [u8], off: usize, idx: usize, av: u16) -> Result<()> {
    if idx >= 27 {
        return Err(Error::BadImage(format!("preset index {idx} out of range")));
    }
    if av < 4096 || av == HW_SWITCH_AV {
        return Err(Error::BadImage(format!(
            "dial code 0x{av:04X} is not a usable preset AV"
        )));
    }
    let start = off + idx * ENTRY_LEN;
    app[start..start + 2].copy_from_slice(&av.to_le_bytes());
    Ok(())
}
