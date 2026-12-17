//! One-shot: decode all 16 cfg rows, fresh HID handle per row.
use ea9up_core::cfg;

fn main() {
    for r in 0..16usize {
        let addr = ea9up_core::consts::CFG_BASE + (r as u32) * 256;
        let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
        let mut p = ea9up_core::bootproto::BootProto::new(dev);
        let row = ea9up_core::block_on(p.dump(addr, 256)).expect("dump");
        drop(p);
        let mut b = [0xFF; 256];
        b.copy_from_slice(&row);
        match cfg::decode_row(&b) {
            Some((t, v)) => println!("row {r:2}: t={t:#010x} {v:?}"),
            None => println!("row {r:2}: blank/torn"),
        }
    }
}
