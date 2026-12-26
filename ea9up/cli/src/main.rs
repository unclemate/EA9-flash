//! Thin CLI front over ea9up-core: the same calls the GUI makes, with
//! English text only (the GUI owns i18n).  Every error prints the failed
//! step and the recovery; exit code 1 on any error.

use ea9up_core::block_on;
use ea9up_core::bootproto::BootProto;
use ea9up_core::cfg::CfgValue;
use ea9up_core::consts::{APP_BASE, APP_MAX, VID, PID};

const APP_BYTES: usize = (ea9up_core::consts::CFG_BASE - APP_BASE) as usize;
use ea9up_core::error::{Error, Result};
use ea9up_core::pipeline::{self, CfgChange};
use ea9up_core::pseudo::{start_version, Manifest};
use ea9up_core::sidecar::{self, Sidecar};
use ea9up_core::transport_hid;
use sha2::{Digest, Sha256};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = init_logging(args);
    match run(&args) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("error: {e}");
            exit(1);
        }
    }
}

/// Strip `--log-level <lvl>` / `--log-level=<lvl>` from args and init
/// env_logger with it (default DEBUG in debug builds, INFO in release;
/// RUST_LOG overrides the level when no flag is given).
fn init_logging(args: Vec<String>) -> Vec<String> {
    let mut level: Option<String> = None;
    let mut rest = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            level = Some(a);
            skip = false;
        } else if let Some(v) = a.strip_prefix("--log-level=") {
            level = Some(v.to_string());
        } else if a == "--log-level" {
            skip = true;
        } else {
            rest.push(a);
        }
    }
    // debug build -> DEBUG, release build -> INFO; by default only the
    // ea9up crates log (the trailing `off` silences third-party crates)
    let default_level = if cfg!(debug_assertions) { "debug" } else { "info" };
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        format!("ea9up_core={default_level},ea9up_cli={default_level},ea9up_gui={default_level},off"),
    ));
    if let Some(l) = level {
        b.parse_filters(&l);
    }
    b.format(|buf, rec| {
        let (file, line) = (
            rec.file().unwrap_or("?").trim_end_matches(".rs"),
            rec.line().unwrap_or(0),
        );
        writeln!(
            buf,
            "[{}] {:5} [{file}:{line}] {}",
            buf.timestamp(),
            rec.level(),
            rec.args()
        )
    })
    .init();
    rest
}

fn usage() -> ! {
    eprintln!(
        "usage: ea9up-cli <command>\n\
         \x20 check                          show the device's firmware version\n\
         \x20 flash <image> --manifest M     flash firmware (names from the sidecar are re-applied)\n\
         \x20 read-params                    show the device's parameters\n\
         \x20 write-params <image> <change>...  (image must match the installed firmware)\n\
         \x20   changes: --lens <0..26>  --hw <1|2>  --reset-cal  --exit-pupil <f-stop>:<value>\n\
         \x20            --name <av>:<name>  --scale <av>:<value> (0 clears)\n\
         \x20            (av = the lens table's dial code, 4096..=7000)\n\
         \x20 names <image> [--set <idx>=<name>] [--focal <idx>=<mm>] [--stop <idx>=<F>]\n\
         \x20   edit the sidecar's lens names, focals and dial stops\n\
         \x20 global: --log-level <error|warn|info|debug|trace>  (default: DEBUG in debug builds, INFO in release)"
    );
    exit(2);
}

fn run(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("check") => cmd_check(),
        Some("flash") => cmd_flash(&args[1..]),
        Some("read-params") => cmd_read_params(),
        Some("write-params") => cmd_write_params(&args[1..]),
        Some("names") => cmd_names(&args[1..]),
        Some("verify") => cmd_verify(&args[1..]),
        _ => usage(),
    }
}

fn open_device() -> Result<BootProto<transport_hid::HidTransport>> {
    log::debug!("opening HID device {:04X}:{:04X}", VID, PID);
    Ok(BootProto::new(transport_hid::open(VID, PID)?))
}

fn image_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read_image(path: &str) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    // an exact full pseudo-image (a recovery bundle) is flashable as-is
    let is_pseudo = bytes.len() == APP_MAX + 4096;
    if bytes.len() >= APP_MAX && !is_pseudo {
        return Err(Error::BadImage(format!(
            "{} is {} bytes; the app image must stay below 0x{:X} (or be an \
             exact {}-byte recovery bundle)",
            path,
            bytes.len(),
            APP_MAX,
            APP_MAX + 4096
        )));
    }
    Ok(bytes)
}

fn cmd_check() -> Result<()> {
    let mut p = open_device()?;
    let (a, b, c) = block_on(p.check())?;
    println!("device reports firmware {a}.{b}.{c}");
    Ok(())
}

/// Validate and apply the sidecar's lens names.  Both flash and write-params
/// must go through this: write-params compares the image against the INSTALLED
/// app, and an unpatched image never matches an app that carries names.
fn patch_image(image_path: &str, bytes: &[u8]) -> Result<Vec<u8>> {
    // An exact pseudo-image (recovery bundle) flashes as-is -- it already
    // contains the cfg region the device must get back.
    let is_pseudo = bytes.len() == APP_MAX + 4096;
    let mut patched = bytes.to_vec();
    if is_pseudo {
        println!(
            "flashing a full pseudo-image (recovery bundle) -- cfg region restored with it"
        );
        return Ok(patched);
    }
    // plain and pseudo images alike must look like EA9 firmware before
    // a single byte leaves: vector table, size, lens table exactly once
    ea9up_core::pseudo::validate_app(&patched)?;
    // Names from the sidecar are re-applied to whatever image is loaded.
    let sidecar_path = Path::new(image_path).with_file_name("ea9up.json");
    if let Some(sc) = Sidecar::load(&sidecar_path)? {
        let hash = image_hash(bytes);
        let off = ea9up_core::lens_table::locate(&patched)?;
        if sc.can_apply(&hash, &patched) {
            let n = sc.apply(&mut patched, off)?;
            let (names, focals, stops) = sc.applied_counts();
            println!(
                "re-applied from {}: {names} name(s), {focals} focal(s), {stops} dial stop(s) \
                 over {n} preset(s)",
                sidecar_path.display()
            );
        } else {
            // silent drift would flash names the user believes are in
            return Err(Error::Refused(format!(
                "sidecar {} does not match this image (hash/schema drift) \
                 -- rebuild it with `names` before flashing",
                sidecar_path.display()
            )));
        }
    }
    Ok(patched)
}

fn cmd_flash(args: &[String]) -> Result<()> {
    let image_path = args.first().ok_or_else(|| {
        Error::Refused("flash needs an image path".into())
    })?;
    let manifest_path = flag_value(args, "--manifest").map(PathBuf::from);
    let raw = args.iter().any(|a| a == "--raw");

    let patched = if raw {
        // STOCK images: no modded lens-table layout to find, no sidecar,
        // and no APP_MAX cap -- stock code legitimately lives across our
        // cfg base (consts.rs, STOCK_APP_SPAN).  Keep the garbage guards:
        // size, initial stack pointer, stock span.
        let bytes = std::fs::read(image_path)?;
        ea9up_core::pseudo::validate_stock_app(&bytes)?;
        println!("raw flash: stock image, lens-table and sidecar checks skipped");
        bytes
    } else {
        let bytes = read_image(image_path)?;
        patch_image(image_path, &bytes)?
    };

    let manifest = match &manifest_path {
        Some(m) => {
            let mf = Manifest::load(m)?;
            mf.verify_hash(Path::new(image_path))?;
            Some(mf)
        }
        None => None,
    };
    // CHECK on its own handle: START+stream must run on a freshly opened
    // handle (any READ before START desyncs the stream), and the big
    // app-region dump wedges the device (2026-12-10) -- so a flash needs a
    // manifest for the START version triplet instead of comparing by dump.
    let installed = {
        let mut p = open_device()?;
        let v = block_on(p.check())?;
        log::info!("device reports firmware {}.{}.{}", v.0, v.1, v.2);
        v
    };
    let version = start_version(manifest.as_ref(), installed, false)?;
    println!("starting flash, declaring version {}.{}.{}", version.0, version.1, version.2);
    let mut p = open_device()?;
    progress_printer(&mut p);
    block_on(p.start(version))?;
    // stream the whole app span padded with 0xFF: the erase follows the
    // written bytes, so an unpadded image would leave the previous bigger
    // build's tail behind -- exactly what `verify` then rejects.  A raw
    // stock image pads to the stock span instead: same reasoning, and a
    // short raw image must not leave a modded build's tail in place.
    let image = if raw {
        let mut v = patched;
        v.resize(ea9up_core::consts::STOCK_APP_SPAN, 0xFF);
        v
    } else {
        let mut v = patched;
        v.resize(APP_BYTES as usize, 0xFF);
        v
    };
    log::info!("streaming {} bytes to 0x{APP_BASE:08X}", image.len());
    block_on(p.stream(&image))?;
    // `verify` reads the image through the modded lens table, which a
    // stock image does not have -- the CHECK version triplet is the stock
    // flash's verification.
    let next_step = if raw {
        " done -- unplug the adapter, plug it back in, then run:\n  ea9up-cli check"
    } else {
        " done -- unplug the adapter, plug it back in, then run:\n  ea9up-cli verify {image_path}"
    };
    println!("{}", next_step.replace("{image_path}", image_path));
    Ok(())
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1).cloned())
}

fn cmd_read_params() -> Result<()> {
    let mut p = open_device()?;
    let st = block_on(pipeline::read_device(&mut p))?;
    println!("firmware {}.{}.{}", st.version.0, st.version.1, st.version.2);
    for (t, v, slot) in ea9up_core::cfg::decode_region(&st.cfg) {
        if t == ea9up_core::cfg::T_LENS {
            if let CfgValue::U32(idx) = v {
                let names = ea9up_core::lens_table::locate(&st.app)
                    .and_then(|off| ea9up_core::lens_table::names(&st.app, off))
                    .ok();
                let name = names.as_ref().and_then(|n| n.get(idx as usize));
                println!(
                    "lens preset {idx}{} (slot {slot})",
                    name.map(|n| format!(" ({n})")).unwrap_or_default()
                );
            }
        } else if t == ea9up_core::cfg::T_HW {
            if let CfgValue::U32(hw) = v {
                println!("hardware version {hw} (slot {slot})");
            }
        } else if t == ea9up_core::cfg::T_CAL {
            match v {
                CfgValue::Pair(v1, v2) => {
                    let s = ea9up_core::cfg::decode_cal_sweep(v1, v2);
                    if !s.fresh {
                        println!(
                            "stale sweep row (focal {} mm, round {}, best {}) \
                             -- the device will retire it at next boot",
                            s.focal, s.idx + 1, s.best
                        );
                    } else {
                        let stage = if s.idx < 7 { "stage1" } else { "stage2" };
                        println!(
                            "exit-pupil sweep in flight: focal {} mm, round {}/9 ({}) \
                             idle boots {}, best {} (score {}{}){} \
                             (slot {slot})",
                            s.focal,
                            s.idx + 1,
                            stage,
                            s.idle,
                            s.best,
                            s.best_score,
                            if s.best_score == 0x7FFF { ", none scored" } else { "" },
                            if s.qualified { ", journal qualified" } else { ", NOT journal-qualified" },
                        );
                    }
                }
                other => println!("calibration sweep state {other:?} (slot {slot})"),
            }
        } else if t == ea9up_core::cfg::T_CALRES {
            if let CfgValue::Journal(j) = v {
                println!("exit-pupil journal (slot {slot}):");
                // the journal is keyed by dial select_av -- print every
                // entry as its f-number stop (garbage keys show as raw);
                // the (0, 0) leading pair is the firmware's reset
                // tombstone, not an entry
                for &(k, v) in j.iter().filter(|&&e| e != (0, 0)) {
                    let label = match ea9up_core::lens_table::f_number_from_av(k) {
                        Some(f) => format!("f/{f:.1}"),
                        None => format!("{k} (raw key)"),
                    };
                    println!("  {label:>7} -> {v}");
                }
            }
        } else if t == ea9up_core::cfg::T_NAME {
            // the name table prints below, merged across its rows
        } else {
            println!("cfg 0x{t:08X} = {v:?} (slot {slot})");
        }
    }
    let names = ea9up_core::cfg::decode_names(&st.cfg);
    if !names.is_empty() {
        println!("lens names (host table, keyed by dial code):");
        for (av, name) in names {
            println!("  av {av:>4} -> {name}");
        }
    }
    let scales = ea9up_core::cfg::decode_scales(&st.cfg);
    if !scales.is_empty() {
        println!("defocus scales (host table, keyed by dial code):");
        for (av, scale) in scales {
            println!("  av {av:>4} -> {scale}");
        }
    }
    Ok(())
}

fn cmd_write_params(args: &[String]) -> Result<()> {
    let image_path = args
        .first()
        .ok_or_else(|| Error::Refused("write-params needs an image path".into()))?;
    let fresh = args.iter().any(|a| a == "--fresh");
    let args: Vec<String> = args.iter().filter(|a| a.as_str() != "--fresh").cloned().collect();
    let mut changes = parse_changes(&args[1..])?;
    if changes.is_empty() {
        return Err(Error::Refused(
            "write-params needs at least one change (--lens/--hw/--reset-cal/--home/--exit-pupil/--name/--scale)"
                .into(),
        ));
    }
    let app = patch_image(image_path, &read_image(image_path)?)?;
    let bundle_dir = bundle_dir()?;

    // Pass 1: read, merge, save the bundle, flash.
    let mut p = open_device()?;
    let st = if fresh {
        // the big app-region dump wedges the device into fabricated-reply
        // mode, and the cfg may be poisoned anyway -- --fresh needs neither:
        // version from CHECK, cfg built from scratch, app = the image
        let version = block_on(p.check())?;
        pipeline::DeviceState { version, app: padded_app(&app), cfg: [0xFF; 4096] }
    } else {
        // the big app-region dump of read_device wedges the device into
        // fabricated-reply mode (2026-12-10) -- a wedged device ACKs the
        // whole stream without programming a page.  Safe read: version
        // from CHECK, cfg from a short dump, app = the image (which must
        // match the installed firmware; verify_write proves it after)
        let version = block_on(p.check())?;
        let cfg = block_on(pipeline::dump_cfg(&mut p))?;
        // a pre-migration device keys its name/scale rows by focal: writing
        // them now would bury the records before the firmware can migrate
        // them -- flash the new firmware first, then write parameters
        let legacy = ea9up_core::cfg::decode_names(&cfg).iter().any(|&(k, _)| k < 4096)
            || ea9up_core::cfg::decode_scales(&cfg).iter().any(|&(k, _)| k < 4096);
        if legacy
            && changes
                .iter()
                .any(|c| matches!(c, CfgChange::SetNames(_) | CfgChange::SetScales(_)))
        {
            return Err(Error::Refused(
                "the device's name/scale tables still use the old focal keys -- \
                 flash the new firmware first (it migrates them at boot), \
                 then write parameters"
                    .into(),
            ));
        }
        pipeline::DeviceState { version, app: padded_app(&app), cfg }
    };
    // a --name flag edits one entry of the device's existing table (an
    // empty name removes) -- it never rewrites the whole table
    if let Some(pos) = changes.iter().position(|c| matches!(c, CfgChange::SetNames(_))) {
        if let Some(CfgChange::SetNames(n)) = changes.get(pos) {
            let mut merged = ea9up_core::cfg::decode_names(&st.cfg);
            for (f, name) in n {
                merged.retain(|(f2, _)| f2 != f);
                if !name.is_empty() {
                    merged.push((*f, name.clone()));
                }
            }
            changes[pos] = CfgChange::SetNames(merged);
        }
    }
    // a --scale flag edits one entry of the device's existing scale table
    // the same way -- a 0 value removes
    if let Some(pos) = changes.iter().position(|c| matches!(c, CfgChange::SetScales(_))) {
        if let Some(CfgChange::SetScales(n)) = changes.get(pos) {
            let mut merged = ea9up_core::cfg::decode_scales(&st.cfg);
            for (f, scale) in n {
                merged.retain(|(f2, _)| f2 != f);
                if *scale != 0 {
                    merged.push((*f, *scale));
                }
            }
            changes[pos] = CfgChange::SetScales(merged);
        }
    }
    let new_cfg = pipeline::apply_changes(&st, &changes)?;
    let expected = expected_records(&changes, &st)?;
    // CRITICAL: START+stream must run on a freshly opened handle.  Any
    // READ on the handle before START (check, cfg dump) desyncs the
    // stream and garbage lands in flash (observed 2026-12-10)
    drop(p);
    let mut p = open_device()?;
    block_on(pipeline::write_params(&mut p, &st, &app, &new_cfg, &bundle_dir))?;
    drop(p);
    println!("flashed -- unplug and replug the adapter; waiting (up to 2 min)...");

    // Pass 2: after replug, verify against the decoded records.
    let mut p2 = wait_for_device(120)?;
    progress_printer(&mut p2);
    block_on(pipeline::verify_write(&mut p2, &padded_app(&app), &expected, &[], true, &|_| {}))?;
    println!("verified -- parameters written and flash checked");
    Ok(())
}

/// Reused for stream and verify: one in-place "\r 42%" line per callback.
fn progress_printer(p: &mut BootProto<transport_hid::HidTransport>) {
    p.set_progress(Some(Box::new(|f| {
        eprint!("\r{:>3.0}%", (f * 100.0).clamp(0.0, 100.0));
    })));
}

fn padded_app(app: &[u8]) -> Vec<u8> {
    // compose() pads with 0xFF -- verification must expect the same
    let mut v = app.to_vec();
    v.resize((ea9up_core::consts::CFG_BASE - APP_BASE) as usize, 0xFF);
    v
}

fn expected_records(
    changes: &[CfgChange],
    st: &pipeline::DeviceState,
) -> Result<Vec<(u32, CfgValue)>> {
    let new_cfg = pipeline::apply_changes(st, changes)?;
    Ok(ea9up_core::cfg::decode_region(&new_cfg)
        .into_iter()
        .map(|(t, v, _)| (t, v))
        .collect())
}

fn wait_for_device(
    seconds: u64,
) -> Result<BootProto<transport_hid::HidTransport>> {
    // First REQUIRE the device to disappear: without observing the
    // disconnect, the "replug" could still be the boot transient of the
    // very same enumeration we flashed, whose reads are garbage.
    let mut disconnected = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while std::time::Instant::now() < deadline {
        match open_device() {
            Ok(_) if !disconnected => std::thread::sleep(Duration::from_secs(1)),
            Ok(_) => {
                std::thread::sleep(transport_hid::replug_settle());
                return open_device();
            }
            Err(Error::NoDevice) => {
                disconnected = true;
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(e) => return Err(e),
        }
    }
    Err(Error::Timeout)
}

fn bundle_dir() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("ea9up-recovery");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn parse_changes(args: &[String]) -> Result<Vec<CfgChange>> {
    let mut out = Vec::new();
    let mut names: Vec<(u16, String)> = Vec::new();
    let mut scales: Vec<(u16, u16)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--lens" => {
                let idx: u8 = value(args, &mut i, "--lens")?
                    .parse()
                    .map_err(|_| Error::Refused("--lens needs 0..26".into()))?;
                out.push(CfgChange::SetLens(idx));
            }
            "--hw" => {
                let hw: u32 = value(args, &mut i, "--hw")?
                    .parse()
                    .map_err(|_| Error::Refused("--hw needs 1 or 2".into()))?;
                out.push(CfgChange::SetHw(hw));
            }
            "--reset-cal" => out.push(CfgChange::ResetCal),
            "--home" => {
                let v: u32 = value(args, &mut i, "--home")?
                    .parse()
                    .map_err(|_| Error::Refused("--home needs an absolute encoder count 1..=16383".into()))?;
                out.push(CfgChange::SetHome(v));
            }
            "--name" => {
                let v = value(args, &mut i, "--name")?;
                let (k, name) = v.split_once(':').ok_or_else(|| {
                    Error::Refused("--name needs <av>:<name>, e.g. 5034:Summicron (an empty name removes)".into())
                })?;
                let av: u16 = k
                    .parse()
                    .map_err(|_| Error::Refused(format!("bad dial code {k:?}")))?;
                if !ea9up_core::cfg::valid_cfg_key(av) {
                    return Err(Error::Refused(format!(
                        "{av} is not a lens-table dial code (records are keyed by select_av, av >= 4096)"
                    )));
                }
                names.push((av, name.to_string()));
            }
            "--exit-pupil" => {
                let v = value(args, &mut i, "--exit-pupil")?;
                let (f, val) = v.split_once(':').ok_or_else(|| {
                    Error::Refused("--exit-pupil needs <f-stop>:<value>, e.g. 3.5:500 (the dial slot is identified by its f-number, not its focal)".into())
                })?;
                let stop: f64 = f
                    .parse()
                    .map_err(|_| Error::Refused(format!("bad f-stop {f:?}")))?;
                let av = ea9up_core::lens_table::av_from_f_number(stop);
                if !(4096..=7000).contains(&av) {
                    return Err(Error::Refused(format!(
                        "f-stop {stop} is not a dial preset slot"
                    )));
                }
                out.push(CfgChange::SetExitPupil {
                    av,
                    value: val
                        .parse()
                        .map_err(|_| Error::Refused(format!("bad value {val:?}")))?,
                });
            }
            "--scale" => {
                let v = value(args, &mut i, "--scale")?;
                let (k, val) = v.split_once(':').ok_or_else(|| {
                    Error::Refused("--scale needs <av>:<value>, e.g. 5034:21 (0 clears)".into())
                })?;
                let av: u16 = k
                    .parse()
                    .map_err(|_| Error::Refused(format!("bad dial code {k:?}")))?;
                if !ea9up_core::cfg::valid_cfg_key(av) {
                    return Err(Error::Refused(format!(
                        "{av} is not a lens-table dial code (records are keyed by select_av, av >= 4096)"
                    )));
                }
                scales.push((
                    av,
                    val.parse().map_err(|_| Error::Refused(format!("bad value {val:?}")))?,
                ));
            }
            other => return Err(Error::Refused(format!("unknown change {other:?}"))),
        }
        i += 1;
    }
    if !names.is_empty() {
        out.push(CfgChange::SetNames(names));
    }
    if !scales.is_empty() {
        out.push(CfgChange::SetScales(scales));
    }
    Ok(out)
}

fn value(args: &[String], i: &mut usize, flag: &str) -> Result<String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| Error::Refused(format!("{flag} needs a value")))
}

fn cmd_verify(args: &[String]) -> Result<()> {
    let image_path = args
        .first()
        .ok_or_else(|| Error::Refused("verify needs an image path".into()))?;
    let app = patch_image(image_path, &read_image(image_path)?)?;
    let mut p = open_device()?;
    let st = block_on(pipeline::read_device(&mut p))?;
    let expected: Vec<(u32, CfgValue)> = ea9up_core::cfg::decode_region(&st.cfg)
        .into_iter()
        .map(|(t, v, _)| (t, v))
        .collect();
    block_on(pipeline::verify_write(&mut p, &padded_app(&app), &expected, &[], true, &|_| {}))?;
    println!("flash matches the image and the cfg decodes cleanly");
    Ok(())
}

fn cmd_names(args: &[String]) -> Result<()> {
    let image_path = args
        .first()
        .ok_or_else(|| Error::Refused("names needs an image path".into()))?;
    let bytes = read_image(image_path)?;
    let off = ea9up_core::lens_table::locate(&bytes)?;
    let sidecar_path = Path::new(image_path).with_file_name("ea9up.json");
    let mut sc = Sidecar::load(&sidecar_path)?.unwrap_or_else(|| Sidecar {
        image_sha256: String::new(),
        schema: sidecar::SCHEMA,
        entries: ea9up_core::lens_table::FOCALS
            .iter()
            .enumerate()
            .map(|(i, &f)| sidecar::SidecarEntry {
                select_av: ea9up_core::lens_table::select_av(f),
                focal_mm: f,
                name: format!("preset {i}"),
                user_focal_mm: None,
                user_select_av: None,
            })
            .collect(),
    });
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--set" || args[i] == "--focal" || args[i] == "--stop" {
            let flag = &args[i];
            i += 1;
            let kv = args.get(i).ok_or_else(|| Error::Refused(format!("{flag} needs idx=value")))?;
            let (idx, val) = kv.split_once('=').ok_or_else(|| {
                Error::Refused(format!("{flag} needs <idx>=<value>"))
            })?;
            let idx: usize = idx
                .parse()
                .map_err(|_| Error::Refused(format!("bad preset index {idx:?}")))?;
            if idx >= sc.entries.len() {
                return Err(Error::Refused(format!("preset index {idx} out of range")));
            }
            let stock_focal = ea9up_core::lens_table::FOCALS[idx];
            match flag.as_str() {
                "--set" => sc.entries[idx].name = val.to_string(),
                "--focal" => {
                    let mm: u16 = val
                        .parse()
                        .map_err(|_| Error::Refused(format!("--focal needs <idx>=<mm>: {val:?}")))?;
                    if !(10..=1000).contains(&mm) {
                        return Err(Error::Refused(format!("focal {mm} mm outside 10..=1000")));
                    }
                    sc.entries[idx].user_focal_mm = (mm != stock_focal).then_some(mm);
                }
                "--stop" => {
                    let f: f64 = val
                        .parse()
                        .map_err(|_| Error::Refused(format!("--stop needs <idx>=<f-number>, e.g. 3=4.0: {val:?}")))?;
                    let av = ea9up_core::lens_table::av_from_f_number(f);
                    sc.entries[idx].user_select_av =
                        (av != ea9up_core::lens_table::select_av(stock_focal)).then_some(av);
                }
                _ => unreachable!(),
            }
        }
        i += 1;
    }
    sc.validate()?;
    sc.image_sha256 = image_hash(&bytes);
    sc.save(&sidecar_path)?;
    let names = ea9up_core::lens_table::names(&bytes, off)?;
    println!("sidecar {} now:", sidecar_path.display());
    for (i, e) in sc.entries.iter().enumerate() {
        println!("  {:2}: {:<24} (was {:?})", i, e.name, names.get(i));
    }
    Ok(())
}

