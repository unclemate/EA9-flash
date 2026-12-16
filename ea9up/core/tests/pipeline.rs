use ea9up_core::block_on;
use ea9up_core::bootproto::BootProto;
use ea9up_core::cfg;
use ea9up_core::error::Error;
use ea9up_core::pipeline::{
    apply_changes, read_device, verify_write, write_params, write_params_bare, CfgChange,
};
use ea9up_core::transport::MockTransport;
use std::path::PathBuf;

const APP_BYTES: usize = 0x17000;
const PAGE: usize = 64;

fn valid_app() -> Vec<u8> {
    let mut app = vec![0u8; 100];
    app[0..4].copy_from_slice(&0x20003348u32.to_le_bytes());
    app
}

/// Script a device whose app region is `app` zero-padded to the full span
/// and whose cfg region is `cfg` -- one scripted READ reply per page.
fn scripted_device(app: &[u8], cfg_region: &[u8; 4096]) -> MockTransport {
    let mut mock = MockTransport::new();
    // CHECK first: a framed reply the protocol layer validates
    let mut check = [0u8; 64];
    check[..4].copy_from_slice(&ea9up_core::consts::MAGIC);
    check[4..6].copy_from_slice(&[0x02, 0x02]);
    check[6..9].copy_from_slice(&[1, 8, 0]);
    mock.push_reply(check);
    scripted_flash(app, cfg_region, &mut mock);
    mock
}

/// The flash pages only -- for calls (like verify_write) that send no
/// CHECK before dumping.
fn scripted_flash(app: &[u8], cfg_region: &[u8; 4096], mock: &mut MockTransport) {
    let mut full_app = app.to_vec();
    full_app.resize(APP_BYTES, 0);
    // read order is cfg first, then the app dump (see read_device)
    for page in cfg_region.chunks(PAGE) {
        let mut r = [0xFF; 64];
        r[..page.len()].copy_from_slice(page);
        mock.push_reply(r);
    }
    for page in full_app.chunks(PAGE) {
        let mut r = [0u8; 64];
        r[..page.len()].copy_from_slice(page);
        mock.push_reply(r);
    }
}

fn blank_cfg() -> [u8; 4096] {
    [0xFF; 4096]
}

#[test]
fn read_device_assembles_app_and_cfg_from_pages() {
    let cfg_region = blank_cfg();
    let mock = scripted_device(&valid_app(), &cfg_region);
    let mut p = BootProto::new(mock);
    let st = block_on(read_device(&mut p)).unwrap();
    assert_eq!(st.version, (1, 8, 0));
    assert_eq!(st.app.len(), APP_BYTES);
    assert_eq!(&st.app[..100], &valid_app()[..]);
    assert_eq!(st.cfg, cfg_region);
}

fn device_with_active_cal2() -> [u8; 4096] {
    let mut region = blank_cfg();
    region[..256].copy_from_slice(&cfg::encode_row_pair(cfg::T_CAL, 1, 5));
    region
}

#[test]
fn set_lens_rejects_an_out_of_range_index() {
    let state = read_state(&valid_app(), &blank_cfg());
    assert!(matches!(
        apply_changes(&state, &[CfgChange::SetLens(27)]),
        Err(Error::Refused(_))
    ));
    assert!(apply_changes(&state, &[CfgChange::SetLens(26)]).is_ok());
}

#[test]
fn set_hw_rejects_other_versions() {
    let state = read_state(&valid_app(), &blank_cfg());
    assert!(matches!(
        apply_changes(&state, &[CfgChange::SetHw(3)]),
        Err(Error::Refused(_))
    ));
}

// The firmware keys its macro latch off HW bits 8/9 (lens_cfg.c); a host
// write must carry the bare version word so both latches clear.
#[test]
fn set_hw_writes_a_bare_version_word() {
    let state = read_state(&valid_app(), &blank_cfg());
    let out = apply_changes(&state, &[CfgChange::SetHw(1)]).unwrap();
    let off = cfg::SLOT_HW * cfg::ROW_BYTES;
    let word = u32::from_le_bytes(out[off + 4..off + 8].try_into().unwrap());
    assert_eq!(word, 1, "HW word must be the bare version, bits 8/9 clear");
}

#[test]
fn two_exit_pupil_edits_both_survive() {
    let state = read_state(&valid_app(), &blank_cfg());
    let out = apply_changes(
        &state,
        &[
            CfgChange::SetExitPupil { av: 5034, value: 650 },
            CfgChange::SetExitPupil { av: 5546, value: 650 },
        ],
    )
    .unwrap();
    let mut r = [0xFF; 256];
    r.copy_from_slice(&out[cfg::SLOT_CALR * 256..(cfg::SLOT_CALR + 1) * 256]);
    let j = match cfg::decode_journal_row(&r) {
        cfg::CfgValue::Journal(j) => j,
        other => panic!("unexpected journal row {other:?}"),
    };
    assert_eq!(ea9up_core::cfg::journal_get(&j, 5034), Some(650));
    assert_eq!(ea9up_core::cfg::journal_get(&j, 5546), Some(650));
}

#[test]
fn an_active_sweep_refuses_every_change_except_reset() {
    let state = read_state(&valid_app(), &device_with_active_cal2());
    assert!(matches!(
        apply_changes(&state, &[CfgChange::SetLens(5)]),
        Err(Error::Refused(_))
    ));
    assert!(apply_changes(&state, &[CfgChange::ResetCal]).is_ok());
}

fn read_state(app: &[u8], cfg_region: &[u8; 4096]) -> ea9up_core::pipeline::DeviceState {
    let mock = scripted_device(app, cfg_region);
    let mut p = BootProto::new(mock);
    let mut st = block_on(read_device(&mut p)).unwrap();
    st.version = (1, 8, 0);
    st
}

#[test]
fn write_params_saves_the_bundle_before_start_and_streams_the_pseudo_image() {
    let app = valid_app();
    let state = read_state(&app, &blank_cfg());
    let new_cfg = cfg::encode_row_u32(cfg::T_LENS, 11);
    let mut want_cfg = blank_cfg();
    want_cfg[..256].copy_from_slice(&new_cfg);

    // after flash: the mock must ack every stream chunk.  Stream size =
    // compose() output (0x18000) -> limit = 0x18400 -> chunks 0x18400/64 + 1
    let chunks = 0x18400usize / 64 + 1;
    let mut mock = MockTransport::new();
    // the START command expects a framed reply first
    let mut start_rep = [0u8; 64];
    start_rep[..4].copy_from_slice(&ea9up_core::consts::MAGIC);
    start_rep[4..6].copy_from_slice(&[0x01, 0x01]);
    mock.push_reply(start_rep);
    for _ in 0..chunks {
        mock.push_reply([0u8; 64]);
    }
    let mut p = BootProto::new(mock);
    let dir = tmp_dir("bundle");
    block_on(write_params(&mut p, &state, &app, &want_cfg, &dir)).unwrap();

    let bundle = std::fs::read(dir.join("recovery.bin")).unwrap();
    let mut want = app.clone();
    want.resize(APP_BYTES, 0);
    want.extend_from_slice(&blank_cfg());
    assert_eq!(bundle, want, "recovery bundle = original app + cfg");

    // the web path (no disk): write_params_bare must stream the exact same
    // bytes and return the identical bundle
    let chunks = 0x18400usize / 64 + 1;
    let mut mock2 = MockTransport::new();
    let mut start_rep = [0u8; 64];
    start_rep[..4].copy_from_slice(&ea9up_core::consts::MAGIC);
    start_rep[4..6].copy_from_slice(&[0x01, 0x01]);
    mock2.push_reply(start_rep);
    for _ in 0..chunks {
        mock2.push_reply([0u8; 64]);
    }
    let mut p2 = BootProto::new(mock2);
    let bundle2 = block_on(write_params_bare(&mut p2, &state, &app, &want_cfg)).unwrap();
    assert_eq!(bundle2, want, "bare bundle = build_recovery_bundle(state)");
    assert_eq!(
        p2.into_inner().sends(),
        {
            // re-run the disk variant's sends? they are gone with p -- compare
            // against the first run's scripted expectation instead: the sends
            // are [START][chunks...] and bare must match the disk sequence,
            // proven by re-running write_params on a fresh mock and comparing
            let chunks = 0x18400usize / 64 + 1;
            let mut mock3 = MockTransport::new();
            let mut start_rep = [0u8; 64];
            start_rep[..4].copy_from_slice(&ea9up_core::consts::MAGIC);
            start_rep[4..6].copy_from_slice(&[0x01, 0x01]);
            mock3.push_reply(start_rep);
            for _ in 0..chunks {
                mock3.push_reply([0u8; 64]);
            }
            let mut p3 = BootProto::new(mock3);
            block_on(write_params(&mut p3, &state, &app, &want_cfg, &dir)).unwrap();
            p3.into_inner().sends()
        },
        "bare and disk variants send the identical byte sequence"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ea9up-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn verify_write_passes_when_flash_matches_and_fails_on_a_flipped_journal() {
    // build the device as it should look AFTER the write
    let app = valid_app();
    let mut full_app = app.clone();
    full_app.resize(APP_BYTES, 0);
    let mut post_cfg = blank_cfg();
    post_cfg[..256].copy_from_slice(&cfg::encode_row_u32(cfg::T_LENS, 11));
    let expected_records = vec![(cfg::T_LENS, cfg::CfgValue::U32(11))];

    let mut mock = MockTransport::new();
    scripted_flash(&app, &post_cfg, &mut mock);
    let mut p = BootProto::new(mock);
    block_on(verify_write(&mut p, &full_app, &expected_records, &[], true, &|_| {})).unwrap();

    // now flip one journal byte in the device's cfg: expect Verify
    let mut bad_cfg = post_cfg;
    // CALR row would be at slot 5 -- craft a wrong LENS copy instead
    bad_cfg[8] ^= 0x01;
    let mut mock = MockTransport::new();
    scripted_flash(&app, &bad_cfg, &mut mock);
    let mut p = BootProto::new(mock);
    match block_on(verify_write(&mut p, &full_app, &expected_records, &[], true, &|_| {})) {
        Err(Error::Verify { .. }) => {}
        other => panic!("expected Verify, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn verify_write_masks_the_log_window_for_debug_images() {
    // a debug image writes its trail into [0x16000, 0x1C000): the mock's
    // app there is garbage, verification must still pass
    let app = valid_app();
    let mut full_app = app.clone();
    full_app.resize(APP_BYTES, 0);
    for b in full_app[0x11000..0x17000].iter_mut() {
        *b = 0x5A;
    }
    let expected_records: Vec<(u32, cfg::CfgValue)> = Vec::new();
    let mut mock = MockTransport::new();
    scripted_flash(&app, &blank_cfg(), &mut mock);
    let mut p = BootProto::new(mock);
    block_on(verify_write(&mut p, &full_app, &expected_records, &[], true, &|_| {})).unwrap();
}

#[test]
fn write_params_refuses_an_app_that_differs_from_the_installed_one() {
    let state = read_state(&valid_app(), &blank_cfg());
    let mut other = valid_app();
    other[50] ^= 0xFF;
    let mock = MockTransport::new();
    let mut p = BootProto::new(mock);
    assert!(matches!(
        block_on(write_params(&mut p, &state, &other, &blank_cfg(), &tmp_dir("x"))),
        Err(Error::Refused(_))
    ));
}

fn journal_state(cfg_region: &[u8; 4096]) -> ea9up_core::pipeline::DeviceState {
    read_state(&valid_app(), cfg_region)
}

fn calr_row(out: &[u8; 4096]) -> cfg::CfgValue {
    let mut r = [0xFF; 256];
    r.copy_from_slice(&out[cfg::SLOT_CALR * 256..(cfg::SLOT_CALR + 1) * 256]);
    cfg::decode_journal_row(&r)
}

fn journal_entries(region: &[u8; 4096]) -> Vec<(u16, u16)> {
    match calr_row(region) {
        cfg::CfgValue::Journal(j) => j,
        other => panic!("unexpected journal row {other:?}"),
    }
}

#[test]
fn remove_drops_the_last_journal_entry_to_a_blank_row() {
    let mut region = blank_cfg();
    let row = cfg::encode_calr(&[(5034, 650)]).unwrap();
    region[cfg::SLOT_CALR * 256..cfg::SLOT_CALR * 256 + 256].copy_from_slice(&row);
    let out = apply_changes(
        &journal_state(&region),
        &[CfgChange::RemoveExitPupil { av: 5034 }],
    )
    .unwrap();
    assert_eq!(journal_entries(&out), Vec::new());
    // the row is fully blank: the firmware reads "no calibration"
    assert!(
        out[cfg::SLOT_CALR * 256..(cfg::SLOT_CALR + 1) * 256]
            .iter()
            .all(|&b| b == 0xFF)
    );
}

#[test]
fn remove_keeps_other_entries_and_the_reset_tombstone() {
    let mut region = blank_cfg();
    let row = cfg::encode_calr(&[(0, 0), (5034, 650), (5546, 700)]).unwrap();
    region[cfg::SLOT_CALR * 256..cfg::SLOT_CALR * 256 + 256].copy_from_slice(&row);
    let out = apply_changes(
        &journal_state(&region),
        &[CfgChange::RemoveExitPupil { av: 5034 }],
    )
    .unwrap();
    assert_eq!(journal_entries(&out), vec![(0, 0), (5546, 700)]);
}

#[test]
fn set_after_remove_preserves_the_tombstone() {
    let mut region = blank_cfg();
    let row = cfg::encode_calr(&[(0, 0)]).unwrap();
    region[cfg::SLOT_CALR * 256..cfg::SLOT_CALR * 256 + 256].copy_from_slice(&row);
    let out = apply_changes(
        &journal_state(&region),
        &[
            CfgChange::SetExitPupil { av: 5034, value: 650 },
            CfgChange::RemoveExitPupil { av: 5034 },
            CfgChange::SetExitPupil { av: 5034, value: 720 },
        ],
    )
    .unwrap();
    assert_eq!(journal_entries(&out), vec![(0, 0), (5034, 720)]);
}

#[test]
fn verify_write_fails_when_a_removed_key_lingers_on_device() {
    let app = valid_app();
    let mut full_app = app.clone();
    full_app.resize(APP_BYTES, 0);
    // device still carries the key the write was supposed to remove
    let mut post_cfg = blank_cfg();
    let row = cfg::encode_calr(&[(5034, 650)]).unwrap();
    post_cfg[cfg::SLOT_CALR * 256..cfg::SLOT_CALR * 256 + 256].copy_from_slice(&row);
    let mut mock = MockTransport::new();
    scripted_flash(&app, &post_cfg, &mut mock);
    let mut p = BootProto::new(mock);
    match block_on(verify_write(&mut p, &full_app, &[], &[5034], true, &|_| {})) {
        Err(Error::Verify { .. }) => {}
        other => panic!("expected Verify, got {:?}", other.map(|_| ())),
    }
    // and passes once the row is blank
    let mut mock = MockTransport::new();
    scripted_flash(&app, &blank_cfg(), &mut mock);
    let mut p = BootProto::new(mock);
    block_on(verify_write(&mut p, &full_app, &[], &[5034], true, &|_| {})).unwrap();
}
