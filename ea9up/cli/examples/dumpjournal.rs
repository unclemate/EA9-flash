//! One-shot: dump the raw CALR journal row from the device.
fn main() {
    let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
    let mut p = ea9up_core::bootproto::BootProto::new(dev);
    let row = ea9up_core::block_on(p.dump(ea9up_core::consts::CFG_BASE + 5 * 256, 256)).expect("dump");
    for w in 0..12 {
        let v = u32::from_le_bytes(row[w * 4..w * 4 + 4].try_into().unwrap());
        print!("w{w}={v:#x} ");
    }
    println!();
    let mut r = [0xFF; 256];
    r.copy_from_slice(&row);
    println!("{:?}", ea9up_core::cfg::decode_journal_row(&r));
}
