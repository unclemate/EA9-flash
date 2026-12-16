//! One-shot: compare device flash windows with the image file.
fn main() {
    let img = std::fs::read(std::env::args().nth(1).expect("image path")).expect("read image");
    let base: u32 = u32::from_str_radix(
        std::env::args().nth(2).expect("offset").trim_start_matches("0x"),
        16,
    )
    .expect("num");
    let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
    let mut p = ea9up_core::bootproto::BootProto::new(dev);
    for chunk in [0x8400u32, 0x8600, 0x400, 0x0] {
        let off = base + chunk;
        let idx = chunk as usize; // image file is APP_BASE-relative
        let got = ea9up_core::block_on(p.dump(off, 16)).expect("dump");
        let want = &img[idx..idx + 16];
        println!(
            "@+{chunk:#x}: got {:02x?} want {:02x?} {}",
            got, want,
            if got == want { "OK" } else { "MISMATCH" }
        );
    }
}
