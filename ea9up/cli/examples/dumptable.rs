//! One-shot: read the device lens table (short read) and print slots.
fn main() {
    let img = std::fs::read("/home/changh/Projects/E-mount-impl-on-Techart-EA9/build/ea9-2.9.0-release.bin").expect("raw image");
    let off = ea9up_core::lens_table::locate(&img).expect("locate");
    let addr = ea9up_core::consts::APP_BASE + off as u32;
    println!("table at {off:#x} -> device {addr:#x}");
    let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
    let mut p = ea9up_core::bootproto::BootProto::new(dev);
    let t = ea9up_core::block_on(p.dump(addr, ea9up_core::lens_table::ENTRY_LEN * 27)).expect("dump");
    let sf = ea9up_core::lens_table::table_focals(&t).expect("parse");
    for (i, (av, f)) in sf.iter().enumerate() {
        if *f != ea9up_core::lens_table::FOCALS[i] || i == 8 || i == 14 {
            println!("slot {i}: av {av:#06x} ({av}) focal {f}");
        }
    }
}
