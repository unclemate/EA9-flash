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
