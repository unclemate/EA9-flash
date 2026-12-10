fn main() {
    let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
    let mut p = ea9up_core::bootproto::BootProto::new(dev);
    match p.check() {
        Ok(v) => println!("check: firmware {}.{}.{}", v.0, v.1, v.2),
        Err(e) => println!("check: {e:?}"),
    }
    for slot in 1u32..=5 {
        let a = 0x1C000 + slot * 256;
        let d = p.dump(a, 16).map(|d| d[..16].iter().map(|&b| format!("{b:02x}")).collect::<String>());
        println!("{slot}: {d:?}");
    }
}
