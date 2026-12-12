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
fn patch_focal_and_select_av_write_in_place() {
    let mut app = table_bytes(None);
    let off = lens_table::locate(&app).unwrap();
    lens_table::patch_focal(&mut app, off, 3, 55).unwrap();
    lens_table::patch_select_av(&mut app, off, 3, 4096 + 256).unwrap();
    assert_eq!(app.len(), table_bytes(None).len());
    let e = off + 3 * lens_table::ENTRY_LEN;
    assert_eq!(u16::from_le_bytes(app[e + 2..e + 4].try_into().unwrap()), 55);
    assert_eq!(u16::from_le_bytes(app[e..e + 2].try_into().unwrap()), 4096 + 256);
}

#[test]
fn patch_focal_and_select_av_validate_ranges() {
    let mut app = table_bytes(None);
    let off = lens_table::locate(&app).unwrap();
    assert!(matches!(
        lens_table::patch_focal(&mut app, off, 0, 9),
        Err(Error::BadImage(_))
    ));
    assert!(matches!(
        lens_table::patch_focal(&mut app, off, 0, 1001),
        Err(Error::BadImage(_))
    ));
    assert!(matches!(
        lens_table::patch_focal(&mut app, off, 27, 50),
        Err(Error::BadImage(_))
    ));
    assert!(matches!(
        lens_table::patch_select_av(&mut app, off, 0, 4095),
        Err(Error::BadImage(_))
    ));
    assert!(matches!(
        lens_table::patch_select_av(&mut app, off, 0, lens_table::HW_SWITCH_AV),
        Err(Error::BadImage(_))
    ));
}

#[test]
fn av_from_f_number_matches_the_select_av_grid() {
    // non-override focals claim focal/10; the 8 overridden ones claim their
    // own stop (gen_optical.py's STOP_OVERRIDE) -- select_av is the truth
    let overrides: [(u16, f64); 8] = [
        (15, 1.6),
        (21, 2.0),
        (24, 2.2),
        (60, 6.3),
        (75, 7.1),
        (85, 8.0),
        (105, 11.0),
        (135, 13.0),
    ];
    for f in FOCALS {
        let stop = overrides
            .iter()
            .find(|&&(k, _)| k == f)
            .map(|&(_, v)| v)
            .unwrap_or(f as f64 / 10.0);
        assert_eq!(
            lens_table::av_from_f_number(stop),
            lens_table::select_av(f),
            "focal {f}"
        );
    }
    assert_eq!(lens_table::av_from_f_number(0.0), 0);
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

#[test]
fn f_number_from_av_round_trips_the_stock_stops() {
    for f in FOCALS {
        let av = lens_table::select_av(f);
        let back = lens_table::f_number_from_av(av).unwrap();
        assert_eq!(lens_table::av_from_f_number(back), av, "av 0x{av:04X}");
    }
    assert!(lens_table::f_number_from_av(4095).is_none());
}

#[test]
fn table_focals_reads_patched_entries() {
    let mut t = table_bytes(None);
    // patch slot 7 (35 mm) to 38 mm the way the flashed device would be
    lens_table::patch_focal(&mut t, 0, 7, 38).unwrap();
    let out = lens_table::table_focals(&t).unwrap();
    assert_eq!(out.len(), 27);
    assert_eq!(out[0], (AVS[0], FOCALS[0]));
    assert_eq!(out[7], (lens_table::select_av(FOCALS[7]), 38));
    // a truncated read is refused, never guessed
    assert!(lens_table::table_focals(&t[..100]).is_err());
}

#[test]
fn table_focals_refuses_garbage_entries() {
    let mut t = table_bytes(None);
    let off = 7 * lens_table::ENTRY_LEN;
    t[off..off + 2].copy_from_slice(&10133u16.to_le_bytes()); // av nonsense
    assert!(lens_table::table_focals(&t).is_err());
    t[off..off + 2].copy_from_slice(&5034u16.to_le_bytes()); // f/3.5 dial av
    t[off + 2..off + 4].copy_from_slice(&38u16.to_le_bytes()); // patched focal
    let out = lens_table::table_focals(&t).unwrap();
    assert_eq!(out[7], (5034, 38));
}

#[test]
fn scan_finds_a_patched_table_structurally() {
    let mut t = table_bytes(None);
    lens_table::patch_focal(&mut t, 0, 8, 38).unwrap();
    let mut window = vec![0x55u8; 1024]; // code-like padding around it
    window.extend_from_slice(&t);
    window.extend_from_slice(&[0x55u8; 1024]);
    let sf = lens_table::scan(&window).unwrap();
    assert_eq!(sf[8], (lens_table::select_av(FOCALS[8]), 38));
    // ambiguous or absent -> refused, never guessed
    let mut twice = t.clone();
    twice.extend_from_slice(&t);
    assert!(lens_table::scan(&twice).is_err());
    assert!(lens_table::scan(&[0x55u8; 4096]).is_err());
}
