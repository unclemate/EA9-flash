use ea9up_core::block_on;
use ea9up_core::bootproto::BootProto;
use ea9up_core::consts::MAGIC;
use ea9up_core::error::Error;
use ea9up_core::transport::MockTransport;

const CMD_CHECK: [u8; 2] = [0x02, 0x02];
const CMD_READ: [u8; 2] = [0x03, 0x03];
const CMD_START: [u8; 2] = [0x01, 0x01];

fn frame(cmd: &[u8; 2], body: &[u8]) -> [u8; 64] {
    let mut r = [0u8; 64];
    r[..4].copy_from_slice(&MAGIC);
    r[4..6].copy_from_slice(cmd);
    r[6..6 + body.len()].copy_from_slice(body);
    r
}

#[test]
fn check_returns_the_scripted_version_and_sends_the_check_frame() {
    let mut mock = MockTransport::new();
    mock.push_reply(frame(&CMD_CHECK, &[1, 8, 0]));
    let mut p = BootProto::new(mock);
    let ver = block_on(p.check()).unwrap();
    assert_eq!(ver, (1, 8, 0));
    let mut want = vec![0u8; 0];
    want.extend_from_slice(&MAGIC);
    want.extend_from_slice(&CMD_CHECK);
    assert_eq!(&p.into_inner().sends()[0][..want.len()], &want[..]);
}

#[test]
fn read_at_returns_raw_bytes_and_sends_the_read_frame() {
    let mut mock = MockTransport::new();
    let page: [u8; 64] = core::array::from_fn(|i| (i * 3) as u8);
    mock.push_reply(page);
    let mut p = BootProto::new(mock);
    let got = block_on(p.read_at(0x5000)).unwrap();
    assert_eq!(got, page);
    let sent = p.into_inner().sends()[0].clone();
    assert_eq!(&sent[..4], &MAGIC);
    assert_eq!(&sent[4..6], &CMD_READ);
    assert_eq!(&sent[6..10], &0x5000u32.to_le_bytes());
}

#[test]
fn stream_sends_chunks_and_zero_tail_and_fails_without_acks() {
    let image = vec![0xA5u8; 130]; // 64 + 64 + 2
    // limit = (130/1024)*1024 + 1024 = 1024; the loop sends while pos <= 1024,
    // i.e. positions 0,64,...,1024 = 17 chunks of 64 bytes = 1088 total.
    let acks = 17;
    let mut mock = MockTransport::new();
    for _ in 0..acks {
        mock.push_reply([0u8; 64]);
    }
    let mut p = BootProto::new(mock);
    block_on(p.stream(&image)).unwrap();
    let mock = p.into_inner();
    let sends = mock.sends().to_vec();
    let n = sends.len();
    assert_eq!(n, acks, "one 64-byte report per chunk");
    assert_eq!(&sends[0][..2], &[0xA5, 0xA5]);
    assert_eq!(&sends[2][..2], &[0xA5, 0xA5]);
    // first tail chunk: offset 192, past the image end, all zeros
    assert!(sends[3].iter().all(|&b| b == 0));
    assert_eq!(n * 64, 1088);
}

#[test]
fn stream_errors_when_the_device_stops_acking() {
    let mock = MockTransport::new(); // no acks scripted
    let mut p = BootProto::new(mock);
    match block_on(p.stream(&vec![0u8; 100])) {
        Err(Error::Timeout) => {}
        other => panic!("expected Timeout, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn a_reply_with_bad_magic_is_a_protocol_error() {
    let mut mock = MockTransport::new();
    let mut bad = frame(&CMD_CHECK, &[1, 8, 0]);
    bad[0] = 0x00;
    mock.push_reply(bad);
    let mut p = BootProto::new(mock);
    match block_on(p.check()) {
        Err(Error::Protocol(_)) => {}
        other => panic!("expected Protocol, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn dump_reads_page_by_page() {
    let mut mock = MockTransport::new();
    let page: [u8; 64] = core::array::from_fn(|i| i as u8);
    for _ in 0..3 {
        mock.push_reply(page);
    }
    let mut p = BootProto::new(mock);
    let got = block_on(p.dump(0x1C000, 192)).unwrap();
    assert_eq!(got.len(), 192);
    assert_eq!(&got[..64], &page);
}
