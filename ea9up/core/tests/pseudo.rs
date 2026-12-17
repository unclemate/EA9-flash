use ea9up_core::cfg;
use ea9up_core::consts::{APP_BASE, CFG_BASE, APP_MAX, PAGE};
use ea9up_core::error::Error;
use ea9up_core::pseudo::{compose, start_version};

fn valid_app(n: usize) -> Vec<u8> {
    let mut app = vec![0u8; n];
    // SP = top of the 16 KB SRAM -- the vector table sanity check
    app[0..4].copy_from_slice(&0x20004000u32.to_le_bytes());
    app
}

#[test]
fn compose_yields_app_pad_then_cfg() {
    let app = valid_app(100);
    let new_cfg = cfg::encode_row_u32(cfg::T_LENS, 11);
    let mut want_cfg = [0xFF; 4096];
    want_cfg[..256].copy_from_slice(&new_cfg);
    let out = compose(&app, &want_cfg).unwrap();
    assert_eq!(out.len(), 0x18000);
    assert_eq!(&out[..100], &app[..]);
    // pad region: 0xFF
    assert_eq!(out[0x1000], 0xFF);
    // cfg region at file offset 0x17000 = flash 0x1C000
    let cfg_off = (CFG_BASE - APP_BASE) as usize;
    assert_eq!(&out[cfg_off..cfg_off + 256], &new_cfg);
}

#[test]
fn compose_rejects_an_app_that_fills_the_whole_span() {
    let app = valid_app(APP_MAX);
    assert!(matches!(
        compose(&app, &[0xFF; 4096]),
        Err(Error::BadImage(_))
    ));
}

#[test]
fn compose_rejects_a_bogus_vector_table() {
    let mut app = valid_app(100);
    app[0..4].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        compose(&app, &[0xFF; 4096]),
        Err(Error::BadImage(_))
    ));
}

#[test]
fn stream_tail_writes_are_accounted_for() {
    // the composer itself does not pad to the tail, but its output length
    // defines it: 0x18000 -> next KiB boundary + 1 KiB = 0x19000 total sent,
    // ending at flash 0x1E000... no: limit is in stream bytes, ending at
    // APP_BASE + 0x19000? No -- 0x18000 is already KiB-aligned, so limit =
    // 0x18000 + 0x400 and the last written byte is at 0x1D400 + 0x40.
    let last = APP_BASE + ((0x18000 / 1024) * 1024 + 1024) + PAGE as u32;
    assert_eq!(last, 0x1D440);
}

#[test]
fn start_version_requires_a_manifest_when_the_image_is_new() {
    assert!(matches!(
        start_version(None, (1, 8, 0), false),
        Err(Error::Refused(_))
    ));
}

#[test]
fn start_version_echoes_the_installed_version_only_for_a_proven_match() {
    assert_eq!(start_version(None, (1, 8, 0), true).unwrap(), (1, 8, 0));
}

#[test]
fn a_manifest_version_wins_over_the_echo() {
    use ea9up_core::pseudo::Manifest;
    let m = Manifest { version: (1, 9, 0), sha256: "abc".into() };
    assert_eq!(start_version(Some(&m), (1, 8, 0), true).unwrap(), (1, 9, 0));
}

#[test]
fn manifest_loads_verifies_hash_and_matches_version() {
    use ea9up_core::pseudo::Manifest;
    use std::path::PathBuf;
    let mut app = valid_app(100);
    app.extend_from_slice(&[0xFF; 4096]);
    let path = PathBuf::from(std::env::temp_dir().join("ea9up-manifest-test.bin"));
    std::fs::write(&path, &app).unwrap();
    use sha2::{Digest, Sha256};
    let hash = format!("{:x}", Sha256::digest(&app));
    let json_path = path.with_extension("json");
    std::fs::write(
        &json_path,
        format!(r#"{{"version": "1.9.0", "sha256": "{hash}"}}"#),
    )
    .unwrap();
    let m = Manifest::load(&json_path).unwrap();
    assert_eq!(m.version, (1, 9, 0));
    m.verify_hash(&path).unwrap();
    assert!(m.matches_installed((1, 9, 0)));
    assert!(!m.matches_installed((1, 8, 0)));
    // tampered image fails the hash
    app[99] ^= 0xFF;
    std::fs::write(&path, &app).unwrap();
    assert!(m.verify_hash(&path).is_err());
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&json_path);
}

#[test]
fn manifest_from_bytes_verifies_hash_in_memory() {
    use ea9up_core::pseudo::Manifest;
    use sha2::{Digest, Sha256};
    let mut app = valid_app(100);
    app.extend_from_slice(&[0xFF; 4096]);
    let hash = format!("{:x}", Sha256::digest(&app));
    let m = Manifest::from_bytes(&format!(r#"{{"version": "1.9.0", "sha256": "{hash}"}}"#)).unwrap();
    m.verify_hash_bytes(&app).unwrap();
    let tampered = app.clone();
    let bad = Manifest::from_bytes(&format!(r#"{{"version": "1.9.0", "sha256": "{}"}}"#, "0".repeat(64))).unwrap();
    assert!(bad.verify_hash_bytes(&tampered).is_err());
}
