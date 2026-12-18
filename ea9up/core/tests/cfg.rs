use ea9up_core::cfg;
use ea9up_core::error::Error;
use ea9up_core::lens_table::{self, FOCALS};

fn blank_row() -> [u8; 256] {
    [0xFF; 256]
}

fn word(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn put_word(row: &mut [u8; 256], idx: usize, v: u32) {
    row[idx * 4..idx * 4 + 4].copy_from_slice(&word(v));
}

#[test]
fn a_blank_row_decodes_to_none() {
    assert_eq!(cfg::decode_row(&blank_row()), None);
}

#[test]
fn encode_row_u32_round_trips() {
    let row = cfg::encode_row_u32(cfg::T_LENS, 11);
    let (t, v) = cfg::decode_row(&row).unwrap();
    assert_eq!(t, cfg::T_LENS);
    assert_eq!(v, cfg::CfgValue::U32(11));
}

#[test]
fn a_pair_with_mismatched_copies_decodes_to_none() {
    let mut row = blank_row();
    put_word(&mut row, 0, cfg::T_HW);
    put_word(&mut row, 1, 1);
    put_word(&mut row, 2, 1);
    put_word(&mut row, 3, 2);
    put_word(&mut row, 4, 2);
    // corrupt the first copy
    put_word(&mut row, 1, 3);
    assert_eq!(cfg::decode_row(&row), None);
}

#[test]
fn encode_row_pair_round_trips() {
    let row = cfg::encode_row_pair(cfg::T_HW, 1, 2);
    let (t, v) = cfg::decode_row(&row).unwrap();
    assert_eq!(t, cfg::T_HW);
    assert_eq!(v, cfg::CfgValue::Pair(1, 2));
}

#[test]
fn calr_row_decodes_as_a_journal_and_last_entry_wins() {
    // firmware format (cfg.c cfg_cal_put): no type word, each entry is
    // two separate u32 words [focal, value] from word 0
    let mut row = [0xFF; 256];
    for (i, &(focal, value)) in [(50u16, 650u16), (50, 700), (35, 999)]
        .iter()
        .enumerate()
    {
        let w = (i as usize * 2) * 4;
        row[w..w + 4].copy_from_slice(&(focal as u32).to_le_bytes());
        row[w + 4..w + 8].copy_from_slice(&(value as u32).to_le_bytes());
    }
    let v = cfg::decode_journal_row(&row);
    let cfg::CfgValue::Journal(j) = v else {
        panic!("expected Journal, got {v:?}");
    };
    assert_eq!(cfg::journal_get(&j, 50), Some(700));
    assert_eq!(cfg::journal_get(&j, 35), Some(999));
    assert_eq!(cfg::journal_get(&j, 90), None);
}

#[test]
fn encode_calr_matches_the_firmware_word_layout() {
    let row = cfg::encode_calr(&[(50, 650), (35, 999)]).unwrap();
    let w = |i: usize| u32::from_le_bytes(row[i * 4..i * 4 + 4].try_into().unwrap());
    assert_eq!(w(0), 50); // word 0 is the first focal -- NOT a type word
    assert_eq!(w(1), 650);
    assert_eq!(w(2), 35);
    assert_eq!(w(3), 999);
    assert_eq!(w(4), u32::MAX);
}

#[test]
fn a_torn_cal_entry_reads_as_absent() {
    // a write cut after the focal word must read as no entry (cfg.c)
    let mut row = cfg::encode_calr(&[(50, 650)]).unwrap();
    let v_off = 1 * 4; // second word of the first entry
    row[v_off..v_off + 4].copy_from_slice(&[0xFF; 4]);
    let cfg::CfgValue::Journal(j) = cfg::decode_journal_row(&row) else {
        panic!("expected Journal");
    };
    assert_eq!(cfg::journal_get(&j, 50), None);
}

#[test]
fn a_tombstone_does_not_stop_the_scan_and_survives_a_rewrite() {
    // the firmware keeps its reset tombstone (key 0) in word 0 and lays
    // entries behind it (cfg.c compaction): the decoder must read them
    // and a host rewrite must carry the tombstone back (else the device
    // resurrects the entries the reset buried)
    let row = cfg::encode_calr(&[(0, 0), (50, 700), (35, 650)]).unwrap();
    let cfg::CfgValue::Journal(j) = cfg::decode_journal_row(&row) else {
        panic!("expected Journal");
    };
    assert_eq!(j.first(), Some(&(0, 0)));
    assert_eq!(cfg::journal_get(&j, 50), Some(700));
    assert_eq!(cfg::journal_get(&j, 35), Some(650));
    // a (0, 0) anywhere but the front is refused, not silently dropped
    assert!(matches!(
        cfg::encode_calr(&[(50, 700), (0, 0)]),
        Err(Error::Refused(_))
    ));
}

#[test]
fn encode_calr_accepts_positive_values_and_rejects_zero_and_bad_focals() {
    assert!(cfg::encode_calr(&[(50, 199)]).is_ok());
    assert!(cfg::encode_calr(&[(50, 1)]).is_ok());
    assert!(matches!(
        cfg::encode_calr(&[(50, 0)]),
        Err(Error::Refused(_))
    ));
    assert!(matches!(
        cfg::encode_calr(&[(0, 650)]),
        Err(Error::Refused(_))
    ));
    let too_many = vec![(50u16, 650u16); 33];
    assert!(matches!(
        cfg::encode_calr(&too_many),
        Err(Error::Refused(_))
    ));
}

#[test]
fn every_focal_is_accepted_by_encode_calr() {
    for f in FOCALS {
        assert!(cfg::encode_calr(&[(f, 650)]).is_ok());
    }
}

#[test]
fn carry_verbatim_preserves_unknown_rows_byte_for_byte() {
    let mut region = [0xFF; 4096];
    // slot 0: an unknown type -- must survive untouched
    let mut unknown = blank_row();
    put_word(&mut unknown, 0, cfg::fourcc(b'X', b'Y', b'Z', b'W'));
    put_word(&mut unknown, 1, 0x1234);
    region[..256].copy_from_slice(&unknown);
    // slot 1: replaced
    let new_lens = cfg::encode_row_u32(cfg::T_LENS, 5);
    let out = cfg::carry_verbatim(&region, &[(1, new_lens)]);
    assert_eq!(&out[..256], &unknown);
    let slot1: &[u8; 256] = out[256..512].try_into().unwrap();
    assert_eq!(cfg::decode_row(slot1).unwrap().0, cfg::T_LENS);
}

#[test]
fn decode_region_lists_non_blank_slots() {
    let mut region = [0xFF; 4096];
    region[256..512].copy_from_slice(&cfg::encode_row_u32(cfg::T_LENS, 11));
    let rows = cfg::decode_region(&region);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].2, 1);
    assert_eq!(rows[0].0, cfg::T_LENS);
}

#[test]
fn names_roundtrip_through_a_region() {
    let mut region = [0xFF; cfg::REGION_BYTES];
    let entries = vec![
        (lens_table::select_av(FOCALS[0]), "Summicron 50/2".to_string()),
        (lens_table::select_av(FOCALS[1]), "a".repeat(cfg::NAME_MAX)),
    ];
    for (slot, row) in cfg::encode_names(&entries).unwrap() {
        region[slot * cfg::ROW_BYTES..(slot + 1) * cfg::ROW_BYTES].copy_from_slice(&row);
    }
    let got = cfg::decode_names(&region);
    assert_eq!(got, entries);

    // an empty write clears every row -- removal really removes
    let mut cleared = region;
    for (slot, row) in cfg::encode_names(&[]).unwrap() {
        cleared[slot * cfg::ROW_BYTES..(slot + 1) * cfg::ROW_BYTES].copy_from_slice(&row);
    }
    assert!(cfg::decode_names(&cleared).is_empty());

    // limits fail loud
    assert!(cfg::encode_names(&[(lens_table::select_av(FOCALS[0]), "x".repeat(cfg::NAME_MAX + 1).to_string())]).is_err());
    assert!(cfg::encode_names(&[(0, "no".to_string())]).is_err());

    // verify sees the rows as raw records, not invented single values
    let recs = cfg::decode_region(&region);
    assert!(recs.iter().any(|&(t, _, _)| t == cfg::T_NAME));
}

#[test]
fn scales_roundtrip_through_a_region() {
    let entries: Vec<(u16, u16)> = FOCALS
        .iter()
        .step_by(9)
        .map(|&f| (lens_table::select_av(f), f as u16 + 7))
        .collect();
    let mut region = [0xFF; cfg::REGION_BYTES];
    region[cfg::SLOT_SCALE * cfg::ROW_BYTES
        ..(cfg::SLOT_SCALE + 1) * cfg::ROW_BYTES]
        .copy_from_slice(&cfg::encode_scales(&entries).unwrap());
    assert_eq!(cfg::decode_scales(&region), entries);
    // the row verifies as a raw record -- a bad scale write cannot escape
    assert!(cfg::decode_region(&region).iter().any(|&(t, _, _)| t == cfg::T_SCALE));

    // an all-zero write is a blank row -- a cleared scale really clears
    let mut cleared = region;
    cleared[cfg::SLOT_SCALE * cfg::ROW_BYTES
        ..(cfg::SLOT_SCALE + 1) * cfg::ROW_BYTES]
        .copy_from_slice(&cfg::encode_scales(&[]).unwrap());
    assert!(cfg::decode_scales(&cleared).is_empty());

    // all 27 dial codes fit in the one row
    let all: Vec<(u16, u16)> = FOCALS
        .iter()
        .enumerate()
        .map(|(i, &f)| (lens_table::select_av(f), i as u16 + 1))
        .collect();
    let row = cfg::encode_scales(&all).unwrap();
    assert_eq!(
        row[4],
        lens_table::select_av(FOCALS[0]) as u8,
        "first dial code lands at word 1"
    );
    let mut region2 = [0xFF; cfg::REGION_BYTES];
    region2[cfg::SLOT_SCALE * cfg::ROW_BYTES
        ..(cfg::SLOT_SCALE + 1) * cfg::ROW_BYTES]
        .copy_from_slice(&row);
    assert_eq!(cfg::decode_scales(&region2).len(), FOCALS.len());

    // limits fail loud: a non-dial-code key is refused
    assert!(cfg::encode_scales(&[(0, 21)]).is_err());
}

#[test]
fn encoders_key_by_dial_codes_only() {
    // the firmware looks name/scale records up by the table entry's
    // select_av -- focal keys (ea9up <= v0.2) are refused outright, and
    // only dial codes pass
    let av = lens_table::select_av(FOCALS[0]);
    assert!(cfg::encode_names(&[(av, "by dial code".to_string())]).is_ok());
    let scale_row = cfg::encode_scales(&[(av, 12)]).unwrap();
    let mut region = [0xFF; cfg::REGION_BYTES];
    let slot = cfg::SLOT_SCALE * cfg::ROW_BYTES;
    region[slot..slot + cfg::ROW_BYTES].copy_from_slice(&scale_row);
    assert_eq!(cfg::decode_scales(&region), [(av, 12)]);

    // a focal is never a valid key
    assert!(cfg::encode_names(&[(55, "custom".to_string())]).is_err());
    assert!(cfg::encode_scales(&[(55, 12)]).is_err());
    // nor the f/1.2 hardware-switch code
    assert!(cfg::encode_names(&[(lens_table::HW_SWITCH_AV, "x".into())]).is_err());
    assert!(cfg::encode_scales(&[(lens_table::HW_SWITCH_AV, 1)]).is_err());
    // the xpd journal keeps its own key rules (dial codes and legacy focals)
    let journal_row = cfg::encode_calr(&[(av, 650)]).unwrap();
    let cfg::CfgValue::Journal(j) = cfg::decode_journal_row(&journal_row) else {
        panic!("journal decode");
    };
    assert_eq!(cfg::journal_get(&j, av), Some(650));
    assert!(cfg::encode_calr(&[(0, 650)]).is_err());
}
