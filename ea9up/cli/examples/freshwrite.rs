//! One-shot repair: write a from-scratch cfg region without ANY reads
/// before START (a cfg dump before START desyncs the stream on this
/// device), and without dumping the app region (big dumps wedge it).
fn main() {
    let app = std::fs::read("/home/changh/Projects/E-mount-impl-on-Techart-EA9/build/ea9-rebuild-release.bin").expect("app image");
    let version = {
        let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
        let mut p = ea9up_core::bootproto::BootProto::new(dev);
        ea9up_core::block_on(p.check()).expect("check")
    };
    println!("firmware {}.{}.{}", version.0, version.1, version.2);

    let mut cfg = [0xFFu8; 4096];
    let lens = ea9up_core::cfg::encode_row_u32(ea9up_core::cfg::T_LENS, 11);
    cfg[1 * 256..2 * 256].copy_from_slice(&lens);
    let journal = ea9up_core::cfg::encode_calr(&[(35, 650), (75, 650)]).expect("journal");
    cfg[5 * 256..6 * 256].copy_from_slice(&journal);
    let names = ea9up_core::cfg::encode_names(&[
        (35, "TestLens".into()),
        (75, "7Artisans 75/1.25".into()),
    ])
    .expect("names");
    for (slot, row) in names {
        cfg[slot * 256..(slot + 1) * 256].copy_from_slice(&row);
    }
    let scales = ea9up_core::cfg::encode_scales(&[(35, 10), (75, 16)]).expect("scales");
    cfg[15 * 256..16 * 256].copy_from_slice(&scales);

    let app_bytes = (ea9up_core::consts::CFG_BASE - ea9up_core::consts::APP_BASE) as usize;
    let mut image = app.clone();
    image.resize(app_bytes, 0xFF);
    image.extend_from_slice(&cfg);

    let mut bundle = app;
    bundle.extend_from_slice(&cfg);
    std::fs::write("/tmp/recovery.bin", &bundle).expect("bundle");

    let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("reopen");
    let mut p = ea9up_core::bootproto::BootProto::new(dev);
    p.set_progress(Some(Box::new(|f| eprint!("\r{:>3.0}%", (f * 100.0).clamp(0.0, 100.0)))));
    ea9up_core::block_on(p.start(version)).expect("start");
    ea9up_core::block_on(p.stream(&image)).expect("stream");
    println!("\nflashed -- unplug and replug the adapter");
}
