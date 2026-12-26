//! The parameter-write pipeline: read the device, merge the requested
//! changes over the read-back cfg (everything untouched is carried
//! verbatim -- that is what keeps the calibration journal), save a
//! recovery bundle, flash the pseudo-image, then verify after replug.
//!
//! Safety notes baked into this file:
//! - A device with an active CAL2 sweep refuses every change except an
//!   explicit reset: the app's boot would resume and rewrite that sweep,
//!   fighting what we just flashed.
//! - The recovery bundle is on disk BEFORE the first START byte leaves;
//!   it is the documented recovery for any failure or power loss.
//! - Verification compares cfg as decoded records, not raw bytes: the app
//!   legitimately rewrites cfg at boot (LEN2 normalization, sweep resume).

use crate::bootproto::BootProto;
use crate::cfg::{self, CfgValue};
use crate::consts::{APP_BASE, CFG_BASE, CFG_LEN};
use crate::error::{Error, Result};
use crate::pseudo::compose;
use crate::transport::Transport;
use std::io::Write;
use std::path::{Path, PathBuf};

const APP_BYTES: usize = (CFG_BASE - APP_BASE) as usize;
/// The debug image's diagnostic-trail window, rewritten by the app itself.
const LOG_BASE: usize = 0x16000 - APP_BASE as usize;
const LOG_END: usize = 0x1C000 - APP_BASE as usize;

pub struct DeviceState {
    pub version: (u8, u8, u8),
    pub app: Vec<u8>,
    pub cfg: [u8; 4096],
}

/// Dump the cfg region.  A wedged device can answer with fabricated
/// boot-protocol frames -- callers must not carry such a dump verbatim back
/// to flash (see the CLI's --fresh); there is no in-band way to detect it.
pub async fn dump_cfg<T: Transport>(proto: &mut BootProto<T>) -> Result<[u8; 4096]> {
    let mut cfg = [0xFF; 4096];
    cfg.copy_from_slice(&proto.dump(CFG_BASE, CFG_LEN as usize).await?);
    Ok(cfg)
}

pub async fn read_device<T: Transport>(proto: &mut BootProto<T>) -> Result<DeviceState> {
    let version = proto.check().await?;
    // cfg BEFORE the multi-second app dump: a large dump read leaves the
    // HID reply stream desynced and the cfg region then reads as stale
    // echo frames
    let cfg = dump_cfg(proto).await?;
    let app = proto.dump(APP_BASE, APP_BYTES).await?;
    Ok(DeviceState { version, app, cfg })
}

#[derive(Debug, Clone)]
pub enum CfgChange {
    SetLens(u8),
    SetHw(u32),
    /// the absolute-encoder HOME (optical infinity), for recovery only:
    /// the firmware normally maintains it itself
    SetHome(u32),
    ResetCal,
    /// keyed by the slot's dial select_av (>4095): a slot keeps its
    /// calibration when the host patches its focal
    SetExitPupil { av: u16, value: u16 },
    /// drop the journal entry for av: the firmware then falls back to its
    /// compiled-in default for that slot
    RemoveExitPupil { av: u16 },
    SetNames(Vec<(u16, String)>),
    SetScales(Vec<(u16, u16)>),
    /// true = that dial gesture is enabled (HW bits 11-13; host writes the
    /// version + flags alone, clearing the firmware's latches)
    SetGestures { inf: bool, macro_focus: bool, identity: bool },
}

fn row(region: &[u8; 4096], slot: usize) -> [u8; 256] {
    let mut r = [0xFF; 256];
    r.copy_from_slice(&region[slot * 256..(slot + 1) * 256]);
    r
}

fn put_row(region: &mut [u8; 4096], slot: usize, r: &[u8; 256]) {
    region[slot * 256..(slot + 1) * 256].copy_from_slice(r);
}

/// The HW record's raw value, or the firmware default (version 2, no
/// flags) when the row is absent.
fn hw_row_value(region: &[u8; 4096]) -> u32 {
    cfg::decode_row(&row(region, cfg::SLOT_HW))
        .filter(|&(t, _)| t == cfg::T_HW)
        .and_then(|(_, v)| match v {
            CfgValue::U32(v) => Some(v),
            _ => None,
        })
        .unwrap_or(2)
}

pub fn apply_changes(state: &DeviceState, changes: &[CfgChange]) -> Result<[u8; 4096]> {
    let rows = cfg::decode_region(&state.cfg);
    // The sweep row is a Pair when a sweep is in flight; the app's boot
    // would resume it, so any other change on such a device is refused.
    let active_cal2 = rows.iter().any(|&(t, ref v, _)| {
        t == cfg::T_CAL && matches!(v, CfgValue::Pair(_, _))
    });
    if active_cal2 && !matches!(changes, [CfgChange::ResetCal]) {
        return Err(Error::Refused(
            "a calibration sweep is active on the device -- finish or reset \
             it on the camera before writing parameters"
                .into(),
        ));
    }

    let mut out = state.cfg;
    for ch in changes {
        match *ch {
            CfgChange::SetLens(idx) => {
                if idx as usize >= crate::lens_table::FOCALS.len() {
                    return Err(Error::Refused(format!("lens index {idx} out of range")));
                }
                put_row(&mut out, cfg::SLOT_LENS, &cfg::encode_row_u32(cfg::T_LENS, idx as u32));
            }
            CfgChange::SetHw(v) => {
                if v != 1 && v != 2 {
                    return Err(Error::Refused(format!(
                        "hardware version {v} is not 1 or 2"
                    )));
                }
                // clear the firmware latches (bits 8-10), keep the host's
                // gesture-disable bits and anything above
                let keep = hw_row_value(&out) & !0x7FF;
                put_row(&mut out, cfg::SLOT_HW, &cfg::encode_row_u32(cfg::T_HW, keep | v));
            }
            CfgChange::SetHome(v) => {
                if v == 0 || v >= 16384 {
                    return Err(Error::Refused(format!(
                        "home {v} out of range (1..=16383, a 14-bit absolute encoder count)"
                    )));
                }
                put_row(&mut out, cfg::SLOT_HOME, &cfg::encode_row_u32(cfg::T_HOME, v));
            }
            CfgChange::ResetCal => {
                // program a zero first word -- cfg_clear's trick (no erase):
                // for CAL it zeroes the type; for the journal it makes the
                // first focal 0, which no real focal ever matches.
                for slot in [cfg::SLOT_CAL, cfg::SLOT_CALR] {
                    let mut r = row(&state.cfg, slot);
                    if r.iter().all(|&b| b == 0xFF) {
                        continue;
                    }
                    r[0..4].copy_from_slice(&0u32.to_le_bytes());
                    put_row(&mut out, slot, &r);
                }
            }
            CfgChange::SetExitPupil { av, value } => {
                journal_edit(&mut out, av, Some(value))?;
            }
            CfgChange::RemoveExitPupil { av } => {
                journal_edit(&mut out, av, None)?;
            }
            CfgChange::SetNames(ref names) => {
                // blank every name row first so a removed name really goes,
                // then lay down the encoded table -- the whole region is
                // reflashed by write_params, so "erase" is just 0xFF fill
                for slot in cfg::SLOT_NAME_BASE..cfg::SLOT_NAME_BASE + cfg::NAME_ROWS {
                    put_row(&mut out, slot, &[0xFF; 256]);
                }
                for (slot, r) in cfg::encode_names(&names)? {
                    put_row(&mut out, slot, &r);
                }
            }
            CfgChange::SetScales(ref scales) => {
                // the whole region is reflashed by write_params, so a
                // blank row really clears every scale
                put_row(&mut out, cfg::SLOT_SCALE, &cfg::encode_scales(scales)?);
            }
            CfgChange::SetGestures { inf, macro_focus, identity } => {
                let cur = hw_row_value(&out);
                // keep version (bits 0-7) and reserved bits >=14; latches
                // (8-10) clear, disable bits 11-13 take the switches
                let mut v = (cur & 0xFF) | (cur & !0x3FFF);
                if !inf {
                    v |= cfg::HW_GESTURE_INF_OFF;
                }
                if !macro_focus {
                    v |= cfg::HW_GESTURE_MACRO_OFF;
                }
                if !identity {
                    v |= cfg::HW_GESTURE_IDENTITY_OFF;
                }
                put_row(&mut out, cfg::SLOT_HW, &cfg::encode_row_u32(cfg::T_HW, v));
            }
        }
    }
    Ok(out)
}

/// Rewrite the CALR journal row with `value` set for av (None removes the
/// entry).  Edits chain over `out` (which already carries earlier edits'
/// rows) -- reading the original state here would let the last edit drop
/// every earlier one.
fn journal_edit(out: &mut [u8; 4096], av: u16, value: Option<u16>) -> Result<()> {
    let mut entries = match cfg::decode_journal_row(&row(out, cfg::SLOT_CALR)) {
        CfgValue::Journal(j) => j,
        _ => Vec::new(),
    };
    // carry the firmware's reset tombstone back as the leading (0, 0)
    // (encode_calr accepts it there only) -- dropping it would resurrect
    // whatever the reset buried
    let tomb = if entries.first() == Some(&(0, 0)) {
        entries.remove(0);
        true
    } else {
        false
    };
    // sanitize: entries a desynced write left behind (keys that are neither
    // a plausible focal nor a dial av, or zero values) are unreadable by the
    // firmware and would fail encode_calr, blocking every legitimate rewrite
    let plausible = |k: u16| (10..=1000).contains(&k) || (4096..=7000).contains(&k);
    entries.retain(|&(k, v)| plausible(k) && v > 0);
    // latest entry for an av wins -- drop earlier ones so the rewritten row
    // stays small; a remove drops every one
    entries.retain(|&(f, _)| f != av);
    if let Some(v) = value {
        entries.push((av, v));
    }
    if tomb {
        entries.insert(0, (0, 0));
    }
    put_row(out, cfg::SLOT_CALR, &cfg::encode_calr(&entries)?);
    Ok(())
}

/// Windows rename cannot replace an existing file -- remove first.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn app_matches_installed(state: &DeviceState, app_for_flash: &[u8]) -> bool {
    if app_for_flash.len() > APP_BYTES || app_for_flash.len() >= crate::consts::APP_MAX {
        return false;
    }
    if app_for_flash != &state.app[..app_for_flash.len()] {
        return false;
    }
    // the unread tail of the installed app must be untouched flash
    state.app[app_for_flash.len()..]
        .iter()
        .all(|&b| b == 0x00 || b == 0xFF)
}

/// The recovery bundle (original app + cfg) -- the documented recovery for
/// any failure or power loss.  Callers must persist it BEFORE START.
pub fn build_recovery_bundle(state: &DeviceState) -> Vec<u8> {
    let mut bundle = state.app.clone();
    bundle.extend_from_slice(&state.cfg);
    bundle
}

/// Flash [app][pad][new_cfg] and return the recovery bundle bytes.  The
/// caller must have persisted `build_recovery_bundle(state)` (or taken this
/// return value to disk) BEFORE calling: nothing here touches the disk --
/// the web backend holds the bundle in memory behind a download gate.
pub async fn write_params_bare<T: Transport>(
    proto: &mut BootProto<T>,
    state: &DeviceState,
    app_for_flash: &[u8],
    new_cfg: &[u8; 4096],
) -> Result<Vec<u8>> {
    if !app_matches_installed(state, app_for_flash) {
        return Err(Error::Refused(
            "the supplied image does not match the installed firmware -- \
             write-params flashes the image it runs on; use the flash \
             command with a manifest to change firmware first"
                .into(),
        ));
    }
    let image = compose(app_for_flash, new_cfg)?;
    let bundle = build_recovery_bundle(state);
    proto.start(state.version).await?;
    proto.stream(&image).await?;
    Ok(bundle)
}

/// Save the bundle, then flash [app][pad][new_cfg].  The caller closes the
/// device, asks the user to replug, reopens, and calls `verify_write`.
pub async fn write_params<T: Transport>(
    proto: &mut BootProto<T>,
    state: &DeviceState,
    app_for_flash: &[u8],
    new_cfg: &[u8; 4096],
    bundle_dir: &Path,
) -> Result<PathBuf> {
    if !app_matches_installed(state, app_for_flash) {
        return Err(Error::Refused(
            "the supplied image does not match the installed firmware -- \
             write-params flashes the image it runs on; use the flash \
             command with a manifest to change firmware first"
                .into(),
        ));
    }
    let image = compose(app_for_flash, new_cfg)?;
    let bundle_path = bundle_dir.join("recovery.bin");
    atomic_write(&bundle_path, &build_recovery_bundle(state))?;
    proto.start(state.version).await?;
    proto.stream(&image).await?;
    Ok(bundle_path)
}

pub async fn verify_write<T: Transport>(
    proto: &mut BootProto<T>,
    expected_app: &[u8],
    expected_cfg_records: &[(u32, CfgValue)],
    absent_journal_keys: &[u16],
    _debug_image: bool,
    on_progress: &dyn Fn(f32),
) -> Result<()> {
    // cfg BEFORE the app dump, for the same desync reason as read_device
    let total = (CFG_LEN as usize + expected_app.len().min(APP_BYTES)) as f32;
    let mut done = 0usize;
    on_progress(0.0);
    let mut cfg_back = [0xFF; 4096];
    cfg_back.copy_from_slice(&proto.dump(CFG_BASE, CFG_LEN as usize).await?);
    done += CFG_LEN as usize;
    on_progress(done as f32 / total);
    // chunked app dump: progress per chunk (a single huge dump also risks
    // wedging the device, see the 2026-12-10 lesson)
    let want = expected_app.len().min(APP_BYTES);
    let mut app = Vec::with_capacity(want);
    const CHUNK: u32 = 16384;
    let mut off = 0u32;
    while off < want as u32 {
        let n = (want as u32 - off).min(CHUNK);
        app.extend_from_slice(&proto.dump(APP_BASE + off, n as usize).await?);
        off += n;
        done += n as usize;
        on_progress(done as f32 / total);
    }

    // Compare strictly first; differences confined to the LOG window are
    // then tolerated (the debug image writes its trail there after boot).
    // A fixed "always mask" would hide real damage, so the strict pass
    // runs regardless of the image kind.
    let first_bad = (0..expected_app.len().min(APP_BYTES)).find(|&i| app[i] != expected_app[i]);
    if let Some(i) = first_bad {
        let in_log = (LOG_BASE..LOG_END).contains(&i);
        let rest_bad = ((i + 1)..expected_app.len().min(APP_BYTES))
            .find(|&j| app[j] != expected_app[j] && !(in_log && (LOG_BASE..LOG_END).contains(&j)));
        if !in_log || rest_bad.is_some() {
            return Err(verify_err(i));
        }
        // every mismatch lives in the LOG window -- the app's own trail
    }
    // bytes past the expected image must be untouched flash
    if let Some(i) = (expected_app.len().min(APP_BYTES)..APP_BYTES)
        .find(|&i| app[i] != 0x00 && app[i] != 0xFF)
    {
        return Err(verify_err(i));
    }

    // cfg: every expected record must decode equal on the device.  A
    // missing or differing record is a flash verification failure, not a
    // refusal -- the device may be half-written, hence Verify.
    let got = cfg::decode_region(&cfg_back);
    for (t, v) in expected_cfg_records {
        let ok = got
            .iter()
            .any(|&(gt, ref gv, _)| gt == *t && gv == v);
        if !ok {
            return Err(Error::Verify { addr: CFG_BASE, offset: 0 });
        }
    }
    // negative check: a removed journal key must really be gone.  A blank
    // CALR decodes to no record at all, so the positive loop above cannot
    // see a leftover row.
    for &k in absent_journal_keys {
        let still_there = got.iter().any(|&(gt, ref gv, _)| {
            gt == cfg::T_CALRES
                && match gv {
                    CfgValue::Journal(j) => j.iter().any(|&(f, _)| f == k),
                    _ => false,
                }
        });
        if still_there {
            return Err(Error::Verify { addr: CFG_BASE, offset: 0 });
        }
    }
    Ok(())
}

/// Verify only the bytes actually streamed: dump(base, expected.len())
/// and byte-compare, tolerating mismatches confined to the LOG window
/// (the debug image writes its trail there after boot) when
/// `tolerate_log` says so -- a stock image must not tolerate anything,
/// its code fills that window.  The whole expected span is dumped: stock
/// images reach past APP_BYTES, and their tail is exactly where the
/// version metadata sits.  Chunked dumps: progress per chunk (a single
/// huge dump also risks wedging the device, see the 2026-12-10 lesson).
pub async fn verify_stream<T: Transport>(
    proto: &mut BootProto<T>,
    expected: &[u8],
    on_progress: &dyn Fn(f32),
    tolerate_log: bool,
) -> Result<()> {
    let want = expected.len();
    let mut got = Vec::with_capacity(want);
    const CHUNK: u32 = 16384;
    let mut off = 0u32;
    on_progress(0.0);
    while off < want as u32 {
        let n = (want as u32 - off).min(CHUNK);
        log::info!("verify_stream: dumping chunk at {:#x} ({} bytes)", APP_BASE + off, n);
        got.extend_from_slice(&proto.dump(APP_BASE + off, n as usize).await?);
        off += n;
        on_progress(off as f32 / want as f32);
    }
    compare_streamed(expected, &got, tolerate_log)
}

/// The streamed-bytes verdict, split out of verify_stream so tests can pin
/// it: every expected byte must match; mismatches inside the debug build's
/// LOG window are tolerated only when `tolerate_log` says so; a dump that
/// came back short is a refusal, never a tolerance.
fn compare_streamed(expected: &[u8], got: &[u8], tolerate_log: bool) -> Result<()> {
    let n = expected.len().min(got.len());
    if let Some(i) = (0..n).find(|&i| got[i] != expected[i]) {
        let tolerated = |j: usize| {
            got.get(j) == expected.get(j)
                || (tolerate_log && (LOG_BASE..LOG_END).contains(&j))
        };
        if !(i..expected.len()).all(tolerated) {
            return Err(verify_err(i));
        }
    }
    if got.len() < expected.len() {
        return Err(verify_err(got.len()));
    }
    Ok(())
}

fn verify_err(offset: usize) -> Error {
    Error::Verify { addr: APP_BASE + offset as u32, offset }
}

#[cfg(test)]
mod stream_compare_tests {
    use super::*;
    use crate::consts::STOCK_APP_SPAN;

    #[test]
    fn compare_accepts_a_full_stock_sized_match() {
        let expected = vec![0xA5u8; STOCK_APP_SPAN];
        compare_streamed(&expected, &expected, false).unwrap();
    }

    #[test]
    fn compare_catches_tail_corruption_past_app_bytes() {
        // corruption confined to 0x1C000..0x1FE00 -- the region the old
        // APP_BYTES cap never verified, reported as VerifiedOk
        let expected = vec![0x00u8; STOCK_APP_SPAN];
        let mut got = expected.clone();
        got[APP_BYTES + 16] ^= 0xFF;
        assert!(compare_streamed(&expected, &got, false).is_err());
    }

    #[test]
    fn compare_never_indexes_past_the_dumped_bytes() {
        // the device came back short: a refusal, not a tolerance
        let expected = vec![0u8; STOCK_APP_SPAN];
        let got = vec![0u8; APP_BYTES];
        assert!(compare_streamed(&expected, &got, false).is_err());
    }

    #[test]
    fn compare_tolerates_the_log_window_only_when_asked() {
        let mut expected = vec![0u8; LOG_END];
        let mut got = expected.clone();
        got[LOG_BASE + 8] ^= 0xFF;
        assert!(compare_streamed(&expected, &got, true).is_ok());
        assert!(compare_streamed(&expected, &got, false).is_err());
    }

    #[test]
    fn gesture_switches_map_to_hw_bits_and_survive_set_hw() {
        let state = |cfg: [u8; 4096]| DeviceState {
            version: (2, 12, 0),
            app: Vec::new(),
            cfg,
        };
        let c1 = apply_changes(
            &state([0xFF; 4096]),
            &[CfgChange::SetGestures { inf: false, macro_focus: true, identity: false }],
        )
        .unwrap();
        assert_eq!(
            hw_row_value(&c1),
            2 | cfg::HW_GESTURE_INF_OFF | cfg::HW_GESTURE_IDENTITY_OFF
        );
        let c2 = apply_changes(&state(c1), &[CfgChange::SetHw(1)]).unwrap();
        assert_eq!(
            hw_row_value(&c2),
            1 | cfg::HW_GESTURE_INF_OFF | cfg::HW_GESTURE_IDENTITY_OFF
        );
        let c3 = apply_changes(
            &state(c2),
            &[
                CfgChange::SetHw(1),
                CfgChange::SetGestures { inf: true, macro_focus: true, identity: true },
            ],
        )
        .unwrap();
        assert_eq!(hw_row_value(&c3), 1);
        // the host write clears the firmware's mode latch (bits 9-10)
        let c4 = apply_changes(
            &state(cfg_with_hw(2 | 0x200 | cfg::HW_GESTURE_MACRO_OFF)),
            &[CfgChange::SetGestures { inf: true, macro_focus: false, identity: true }],
        )
        .unwrap();
        assert_eq!(hw_row_value(&c4), 2 | cfg::HW_GESTURE_MACRO_OFF);
    }

    fn cfg_with_hw(value: u32) -> [u8; 4096] {
        let mut cfg = [0xFF; 4096];
        put_row(&mut cfg, cfg::SLOT_HW, &cfg::encode_row_u32(cfg::T_HW, value));
        cfg
    }
}
