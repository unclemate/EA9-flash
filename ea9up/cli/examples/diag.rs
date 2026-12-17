fn main() {
    let dev = ea9up_core::transport_hid::open(0x0483, 0x575A).expect("open");
    let mut p = ea9up_core::bootproto::BootProto::new(dev);
    match ea9up_core::block_on(p.check()) {
        Ok(v) => println!("check: firmware {}.{}.{}", v.0, v.1, v.2),
        Err(e) => println!("check: {e:?}"),
    }
    let d = ea9up_core::block_on(p.dump(0x5000, 16)).map(|d| d[..16].iter().map(|&b| format!("{b:02x}")).collect::<String>());
    println!("0x5000: {d:?}");
    for (slot, len) in [(1usize, 16usize), (5, 32), (6, 32), (15, 64)] {
        let a: u32 = 0x1C000 + (slot as u32) * 256;
        let d = ea9up_core::block_on(p.dump(a, len)).map(|d| d[..len].iter().map(|&b| format!("{b:02x}")).collect::<String>());
        println!("{slot}: {d:?}");
    }
}
