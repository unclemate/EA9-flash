//! The 27 focal-coded lens presets, as they sit inside a flashed app image
//! (generated into the firmware by gen_optical.py).  The table's structure
//! is verified before any byte of an image is patched or flashed: names are
//! only edited in place, so a mislocated table would corrupt an image.

use crate::error::{Error, Result};

/// Focal lengths in mm, one preset each, in dial order.
pub const FOCALS: [u16; 27] = [
    14, 15, 18, 21, 24, 25, 28, 32, 35, 40, 45, 50, 56, 60, 75, 85, 90, 100,
    110, 135, 140, 160, 180, 200, 220, 250, 280,
];

/// select_av u16 + focal_mm u16 + name[64] + optical[296].
pub const ENTRY_LEN: usize = 2 + 2 + 64 + 296;
const NAME_OFF: usize = 4;
const NAME_LEN: usize = 64;

/// The dial stop for focals whose nearest third stop of focal/10 is not the
/// stop the generator bound them to (gen_optical.py's STOP_OVERRIDE).
const STOP_OVERRIDES: [(u16, f64); 7] = [
    (15, 1.6),
    (21, 2.0),
    (24, 2.2),
    (60, 6.3),
    (75, 7.1),
    (85, 8.0),
    (135, 13.0),
];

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
