//! One-shot: scan the device app region for the lens table, print slots.
fn main() {
    let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
    let mut p = ea9up_core::bootproto::BootProto::new(dev);
    let mut win = Vec::new();
    for k in 0..4u32 {
        let c = ea9up_core::block_on(p.dump(ea9up_core::consts::APP_BASE + k * 16384, 16384))
            .unwrap_or_else(|e| panic!("chunk {k}: {e}"));
        win.extend_from_slice(&c);
    }
    let base = ea9up_core::consts::APP_BASE as usize;
    match ea9up_core::lens_table::scan(&win) {
        Ok(sf) => {
            let off = 0usize; // scan doesn't return offset; re-find manually
            for (i, (av, f)) in sf.iter().enumerate() {
                let stock = ea9up_core::lens_table::FOCALS.get(i).copied();
                if Some(*f) != stock {
                    println!("slot {i}: av {av:#06x} focal {f} (stock {stock:?})");
                }
            }
            println!("all 27: {sf:?}");
            let _ = off; let _ = base;
        }
        Err(e) => println!("scan failed: {e}"),
    }
}
