//! One-shot: read cfg rows 0..5 twice, each read in a fresh HID handle, compare.
fn main() {
    for r in 0..5usize {
        let addr = ea9up_core::consts::CFG_BASE + (r as u32) * 256;
        let mut reads = Vec::new();
        for _ in 0..2 {
            let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
            let mut p = ea9up_core::bootproto::BootProto::new(dev);
            reads.push(ea9up_core::block_on(p.dump(addr, 32)).expect("dump"));
        }
        let same = reads[0] == reads[1];
        let hex = |d: &[u8]| d.iter().map(|&b| format!("{b:02x}")).collect::<String>();
        println!("row {r} stable={same} a={} b={}", hex(&reads[0]), hex(&reads[1]));
    }
}
