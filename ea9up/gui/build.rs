//! Keep the font subset in sync with the locales: editing any yml regenerates
//! assets/font-chars.txt and re-subsets the font.  Needs `pyftsubset`
//! (pip fonttools) and the source font; without them the build still
//! succeeds with a warning and the font test flags stale subsets.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=locales/zh.yml");
    println!("cargo:rerun-if-changed=locales/en.yml");
    println!("cargo:rerun-if-changed=assets/font-chars.txt");
    println!("cargo:rerun-if-changed=../core/lens.json");

    // ship lens.json beside the exe (target/<profile>/) so the GUI finds
    // its override file at startup
    {
        let src = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("../core/lens.json");
        // OUT_DIR = target/<profile>/build/<pkg>-<hash>/out: four levels up
        // is target/<profile>/
        let dst = std::path::Path::new(&std::env::var("OUT_DIR").unwrap())
            .join("../../../../lens.json");
        std::fs::copy(&src, &dst)
            .unwrap_or_else(|e| panic!("copy {} -> {}: {e}", src.display(), dst.display()));
    }

    let texts: Vec<String> = ["locales/zh.yml", "locales/en.yml"]
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect();
    let mut chars: Vec<char> = texts
        .iter()
        .flat_map(|t| t.chars())
        .filter(|c| !c.is_whitespace())
        .collect();
    chars.sort();
    chars.dedup();
    let want: String = chars.into_iter().collect();

    let chars_path = "assets/font-chars.txt";
    let have = std::fs::read_to_string(chars_path).unwrap_or_default();
    if have == want {
        return;
    }
    std::fs::write(chars_path, &want).unwrap();

    // shortcut: the source font and pyftsubset are machine-local; when
    // either is missing, warn -- the font subset test still catches a
    // stale ttf, and font-chars.txt is already updated for the next run.
    let src = std::env::var("EA9UP_FONT_SRC")
        .unwrap_or_else(|_| "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc".into());
    let ok = Command::new("pyftsubset")
        .arg(&src)
        .arg("--font-number=2") // Noto Sans CJK SC inside the ttc
        .arg("--text-file=assets/font-chars.txt")
        .arg("--output-file=assets/NotoSansSC-subset.ttf")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        println!(
            "cargo:warning=font subset not rebuilt (pyftsubset or {src} missing) -- \
             run pyftsubset manually; the font test will fail until the ttf is current"
        );
    }
}
