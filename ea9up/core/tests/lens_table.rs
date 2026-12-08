use ea9up_core::error::Error;
use ea9up_core::lens_table::{self, FOCALS};

/// The 27 dial codes, generated from gen_optical.py's select_av() --
/// including the STOP_OVERRIDE stops (75 mm -> f/7.1 and friends).
const AVS: [u16; 27] = [
    0x1100, 0x1155, 0x11AA, 0x1200, 0x1255, 0x12AA, 0x1300, 0x1355, 0x13AA,
    0x1400, 0x1455, 0x14AA, 0x1500, 0x1555, 0x15AA, 0x1600, 0x1655, 0x16AA,
    0x1700, 0x1755, 0x17AA, 0x1800, 0x1855, 0x18AA, 0x1900, 0x1955, 0x19AA,
];

#[test]
fn select_av_matches_the_generated_truth_for_every_focal() {
    for (i, &f) in FOCALS.iter().enumerate() {
        assert_eq!(lens_table::select_av(f), AVS[i], "focal {f}");
    }
}

fn table_bytes(names: Option<&[&str; 27]>) -> Vec<u8> {
    let mut v = Vec::with_capacity(27 * lens_table::ENTRY_LEN);
    for (i, &f) in FOCALS.iter().enumerate() {
        v.extend_from_slice(&lens_table::select_av(f).to_le_bytes());
        v.extend_from_slice(&f.to_le_bytes());
        let mut name = [0u8; 64];
        if let Some(n) = names {
            name[..n[i].len()].copy_from_slice(n[i].as_bytes());
        }
        v.extend_from_slice(&name);
        v.extend_from_slice(&[0u8; 296]);
    }
    v
}

#[test]
fn locate_finds_a_table_embedded_at_an_arbitrary_even_offset() {
    let tbl = table_bytes(None);
    for off in [0usize, 2, 1000, 50000] {
        let mut app = vec![0xFFu8; off];
        app.extend_from_slice(&tbl);
        app.extend_from_slice(&[0xFF; 64]);
        assert_eq!(lens_table::locate(&app).unwrap(), off, "offset {off}");
    }
}

#[test]
fn locate_rejects_a_shuffled_focal_list() {
    // overwrite entry 3's focal with entry 4's (24): no 27-entry run of
    // matching (select_av, focal) pairs can remain
    let mut app = table_bytes(None);
    let stride = lens_table::ENTRY_LEN;
    let b = 4 * stride;
    let focal24 = app[b + 2..b + 4].to_vec();
    app[3 * stride + 2..3 * stride + 4].copy_from_slice(&focal24);
    assert!(matches!(lens_table::locate(&app), Err(Error::BadImage(_))));
}

#[test]
fn locate_rejects_a_table_short_of_27_entries() {
    let mut app = table_bytes(None);
    let stride = lens_table::ENTRY_LEN;
    app.truncate(26 * stride);
    assert!(matches!(lens_table::locate(&app), Err(Error::BadImage(_))));
}

#[test]
fn names_reads_nul_trimmed_strings() {
    let names: [&str; 27] = core::array::from_fn(|i| match i {
        11 => "Voigtlander 50/1.5",
        _ => "test",
    });
    let app = table_bytes(Some(&names));
    let off = lens_table::locate(&app).unwrap();
    let got = lens_table::names(&app, off).unwrap();
    assert_eq!(got[11], "Voigtlander 50/1.5");
    assert_eq!(got[0], "test");
}

#[test]
fn patch_name_round_trips_and_pads_with_nuls() {
    let mut app = table_bytes(None);
    let off = lens_table::locate(&app).unwrap();
    lens_table::patch_name(&mut app, off, 11, "Voigtlander 50/1.5").unwrap();
    let got = lens_table::names(&app, off).unwrap();
    assert_eq!(got[11], "Voigtlander 50/1.5");
    // layout never moves: the byte after the name field is untouched
    let name_end = off + 11 * lens_table::ENTRY_LEN + 4 + 64;
    assert_eq!(app[name_end], 0);
}

#[test]
fn patch_name_rejects_long_and_non_ascii_names() {
    let mut app = table_bytes(None);
    let off = lens_table::locate(&app).unwrap();
    let long = "x".repeat(64);
    assert!(matches!(
        lens_table::patch_name(&mut app, off, 0, &long),
        Err(Error::BadImage(_))
    ));
    assert!(matches!(
        lens_table::patch_name(&mut app, off, 0, "镜头"),
        Err(Error::BadImage(_))
    ));
}
