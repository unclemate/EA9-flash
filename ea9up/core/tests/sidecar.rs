use ea9up_core::lens_table::{self, FOCALS};
use ea9up_core::sidecar::{self, Sidecar, SidecarEntry};
use std::path::PathBuf;

fn sidecar() -> Sidecar {
    Sidecar {
        image_sha256: "deadbeef".into(),
        schema: sidecar::SCHEMA,
        entries: FOCALS
            .iter()
            .enumerate()
            .map(|(i, &f)| SidecarEntry {
                select_av: lens_table::select_av(f),
                focal_mm: f,
                name: format!("Lens {i}"),
                user_focal_mm: None,
                user_select_av: None,
            })
            .collect(),
    }
}

fn table_app() -> (Vec<u8>, usize) {
    let mut app = vec![0xFFu8; 2 + 27 * lens_table::ENTRY_LEN + 64];
    let mut off = 2usize;
    for &f in FOCALS.iter() {
        app[off..off + 2].copy_from_slice(&lens_table::select_av(f).to_le_bytes());
        app[off + 2..off + 4].copy_from_slice(&f.to_le_bytes());
        off += lens_table::ENTRY_LEN;
    }
    let located = lens_table::locate(&app).unwrap();
    (app, located)
}

fn tmp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ea9up-sidecar-{tag}-{}.json", std::process::id()))
}

#[test]
fn save_and_load_round_trip() {
    let path = tmp_path("rt");
    let sc = sidecar();
    sc.save(&path).unwrap();
    let loaded = Sidecar::load(&path).unwrap().unwrap();
    assert_eq!(loaded.image_sha256, "deadbeef");
    assert_eq!(loaded.schema, sidecar::SCHEMA);
    assert_eq!(loaded.entries.len(), 27);
    assert_eq!(loaded.entries[3].name, "Lens 3");
    let _ = std::fs::remove_file(&path);
}

use std::path::Path;

#[test]
fn load_of_a_missing_file_is_none() {
    assert!(Sidecar::load(Path::new("/nonexistent/ea9up.json")).unwrap().is_none());
}

#[test]
fn can_apply_is_false_on_a_hash_mismatch() {
    let (app, off) = table_app();
    let sc = sidecar();
    assert!(!sc.can_apply("cafebabe", &app));
    let _ = off;
}

#[test]
fn can_apply_is_false_when_an_entry_focal_drifts() {
    let (app, _off) = table_app();
    let mut sc = sidecar();
    sc.entries[5].focal_mm = 99;
    sc.entries[5].user_focal_mm = Some(99);
    assert!(!sc.can_apply("deadbeef", &app));
}

#[test]
fn can_apply_is_true_for_a_matching_sidecar() {
    let (app, _) = table_app();
    let sc = sidecar();
    assert!(sc.can_apply("deadbeef", &app));
}

#[test]
fn apply_patches_the_named_slots_and_returns_the_count() {
    let (mut app, off) = table_app();
    let sc = sidecar();
    let n = sc.apply(&mut app, off).unwrap();
    assert_eq!(n, 27);
    let names = lens_table::names(&app, off).unwrap();
    assert_eq!(names[3], "Lens 3");
}

#[test]
fn apply_replays_user_focal_and_select_av() {
    let (mut app, off) = table_app();
    let mut sc = sidecar();
    sc.entries[3].user_focal_mm = Some(55);
    sc.entries[3].user_select_av = Some(6656); // 0x1A00: above every stock AV
    assert!(sc.can_apply("deadbeef", &app));
    sc.validate().unwrap();
    let n = sc.apply(&mut app, off).unwrap();
    assert_eq!(n, 27);
    let e = off + 3 * lens_table::ENTRY_LEN;
    assert_eq!(u16::from_le_bytes(app[e + 2..e + 4].try_into().unwrap()), 55);
    assert_eq!(u16::from_le_bytes(app[e..e + 2].try_into().unwrap()), 6656);
    let (names, focals, stops) = sc.applied_counts();
    assert_eq!((names, focals, stops), (27, 1, 1));
}

#[test]
fn validate_rejects_duplicate_and_reserved_and_low_av() {
    // a custom AV duplicating slot 0's stock AV
    let mut dup = sidecar();
    dup.entries[3].user_select_av = Some(lens_table::select_av(FOCALS[0]));
    assert!(dup.validate().is_err());
    // two slots claiming the same custom AV
    let mut dup2 = sidecar();
    dup2.entries[3].user_select_av = Some(4200);
    dup2.entries[4].user_select_av = Some(4200);
    assert!(dup2.validate().is_err());
    // below the dial grid
    let mut low = sidecar();
    low.entries[3].user_select_av = Some(5);
    assert!(low.validate().is_err());
    // the hw-switch code
    let mut hw = sidecar();
    hw.entries[3].user_select_av = Some(lens_table::HW_SWITCH_AV);
    assert!(hw.validate().is_err());
    // the untouched sidecar validates
    sidecar().validate().unwrap();
}

#[test]
fn old_sidecar_json_without_new_fields_loads() {
    let path = tmp_path("legacy");
    std::fs::write(
        &path,
        r#"{"image_sha256":"deadbeef","schema":2,"entries":[{"select_av":4608,"focal_mm":14,"name":"x","user_focal_mm":null}]}"#,
    )
    .unwrap();
    let loaded = Sidecar::load(&path).unwrap().unwrap();
    assert_eq!(loaded.entries.len(), 1);
    assert_eq!(loaded.entries[0].user_select_av, None);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn apply_refuses_duplicate_avs_without_touching_the_image() {
    let (mut app, off) = table_app();
    let before = app.clone();
    let mut sc = sidecar();
    sc.entries[3].user_select_av = Some(6656);
    sc.entries[4].user_select_av = Some(6656);
    assert!(sc.apply(&mut app, off).is_err());
    assert_eq!(app, before);
}
