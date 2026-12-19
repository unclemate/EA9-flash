#!/usr/bin/env python3
"""Generate ea9up/core/src/lens_db.rs from Christoph Breitkopf's
measured exit-pupil-distance tables. One-shot generator, not part of the build."""
import html
import re
import subprocess
import sys

PAGES = [
    "https://chr-breitkopf.de/photo/exit_pupil.html",
    "https://chr-breitkopf.de/photo/exit_pupil_nikon_af.html",
]
MAX_NAME = 63
XPD_MIN, XPD_MAX = 200, 4095

# rows the focal-extraction heuristics cannot settle: name -> focal_mm
# rows the focal-extraction heuristics cannot settle: name -> focal_mm
# (single-value zooms: the source measures at the long end)
MANUAL = {
    "Zoom-Nikkor ED 4.5/50-300": 300,
    "Nikon Series E 3.5/75-150": 150,
    "Zoom-Nikkor 3.5/50-135": 135,
    "Soligor AF Zoom 19-35mm 1:3.5-4.5 MC": 35,
    "AF-S NIKKOR 120-300mm f/2.8E FL ED SR VR": 300,
}

# user-measured entries the source pages do not carry: (name, focal_mm,
# exit-pupil mm).  Survive regeneration; merged into the same table.
EXTRA = [
    ("Voigtlander 35mm F1.2 VM II", 35, 65.0),
]

def fetch(url):
    r = subprocess.run(["curl", "-s", "--max-time", "60", url], capture_output=True, text=True, check=True)
    return r.stdout

def cells(line):
    tds = re.findall(r"<td[^>]*>(.*?)</td>", line)
    return [html.unescape(re.sub(r"<[^>]+>", "", c)).replace(" ", " ").strip() for c in tds]

def extract(name):
    n = name.replace("–", "-").replace("@ all (no TC)", "@ all")
    m = re.search(r"@ (\d+(?:\.\d+)?)\s*mm", n)
    if m:
        return [float(m.group(1))]
    m = re.search(r"(\d+(?:\.\d+)?)-(\d+(?:\.\d+)?)\s*mm", n)
    if m and "@ all" in n:
        return [float(m.group(1)), float(m.group(2))]
    m = re.search(r"(?<![\d.-])(\d+(?:\.\d+)?)\s*mm", n)
    if m:
        return [float(m.group(1))]
    m = re.search(r"f=([\d.]+)\s*cm", n)
    if m:
        return [float(m.group(1)) * 10]
    m = re.search(r"1:[\d.]+/(\d+(?:\.\d+)?)", n)
    if m:
        return [float(m.group(1))]
    m = re.search(r"/(\d+(?:\.\d+)?)(?:\s|$|\()", n)
    if m:
        return [float(m.group(1))]
    return []

def parse_page(text):
    from html.parser import HTMLParser

    class T(HTMLParser):
        def __init__(self):
            super().__init__()
            self.rows = []
            self.row = None
            self.cell = None

        def handle_starttag(self, tag, attrs):
            if tag == "tr":
                self.row = []
            elif tag in ("td", "th") and self.row is not None:
                self.cell = []

        def handle_data(self, data):
            if self.cell is not None:
                self.cell.append(data)

        def handle_endtag(self, tag):
            if tag in ("td", "th") and self.cell is not None:
                self.row.append("".join(self.cell))
                self.cell = None
            elif tag == "tr" and self.row is not None:
                self.rows.append(self.row)
                self.row = None

    p = T()
    p.feed(text)
    out = []
    for row in p.rows:
        cs = [re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", "", c))).strip() for c in row]
        if len(cs) < 2:
            continue
        name, val = cs[0], cs[1]
        if val in ("", "N/A", "no data") or "Exit pupil" in val:
            continue
        try:
            val = float(val)
        except ValueError:
            continue
        if name == "Lens" or val != val or val in (float("inf"), float("-inf")):
            continue
        out.append((name, val))
    return out

def main():
    if len(sys.argv) > 1:
        texts = [open(p, encoding="utf-8", errors="replace").read() for p in sys.argv[1:]]
    else:
        texts = [fetch(u) for u in PAGES]
    rows = []
    for text in texts:
        # AF page stores values in a 2048/n lattice; keep as-is (mm)
        for name, val in parse_page(text):
            rows.append((name, val))

    dropped = []
    lenses = {}
    for name, mm in rows:
        focals = extract(name) or ([float(MANUAL[name])] if name in MANUAL else [])
        if not focals:
            dropped.append((name, mm, "no focal"))
            continue
        if "@ all" in name:
            base = re.sub(r"\s*@\s*all.*$", "", name)
        else:
            base = name
        for f in focals:
            xpd = round(mm * 10)
            if not (XPD_MIN <= xpd <= XPD_MAX):
                dropped.append((name, mm, f"xpd {xpd} out of range"))
                continue
            if len(base.encode("utf-8")) > MAX_NAME:
                dropped.append((name, mm, "name too long"))
                continue
            key = (base, f)
            if key in lenses and lenses[key] != xpd:
                dropped.append((name, mm, f"conflict {lenses[key]} vs {xpd}"))
                continue
            lenses[key] = xpd

    for name, f, mm in EXTRA:
        xpd = round(mm * 10)
        if not (XPD_MIN <= xpd <= XPD_MAX):
            print(f"DROP extra: {name!r} xpd {xpd} out of range", file=sys.stderr)
            continue
        lenses[(name, f)] = xpd

    for name, mm, why in dropped:
        print(f"DROP: {name!r} mm={mm} ({why})", file=sys.stderr)
    entries = sorted(((n, int(f), v) for (n, f), v in lenses.items()), key=lambda e: (e[1], e[0]))
    print(f"total rows: {len(rows)}, lenses: {len(entries)}, dropped: {len(dropped)}", file=sys.stderr)

    def esc(s):
        return s.replace("\\", "\\\\").replace('"', '\\"')

    import os
    out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "core", "src", "lens_db.rs")
    with open(out, "w") as w:
        w.write("""//! GENERATED by ea9up/scripts/gen_lens_db.py -- do not edit by hand.
//! Source: Christoph Breitkopf's measured exit-pupil-distance tables
//! (chr-breitkopf.de/photo/exit_pupil.html and .../exit_pupil_nikon_af.html).
//! `xpd` is the device value: round(measured mm * 10), clamped 200..=4095 at
//! generation time; entries outside the range are dropped.

pub struct LensEntry {
    pub name: &'static str,
    pub focal_mm: u16,
    pub xpd: u16,
}

pub static LENSES: &[LensEntry] = &[
""")
        for n, f, v in entries:
            w.write(f'    LensEntry {{ name: "{esc(n)}", focal_mm: {f}, xpd: {v} }},\n')
        w.write("""];

#[cfg(test)]
mod tests {
    use super::LENSES;

    #[test]
    fn db_is_sane() {
        assert!(LENSES.len() > 150, "db unexpectedly small: {}", LENSES.len());
        for e in LENSES {
            assert!((XPD_MIN..=XPD_MAX).contains(&e.xpd), "{}: xpd {}", e.name, e.xpd);
            assert!(e.focal_mm > 0 && e.focal_mm <= 2000, "{}: focal {}", e.name, e.focal_mm);
            assert!(e.name.len() <= 63, "name too long: {}", e.name);
            assert!(!e.name.trim().is_empty());
        }
        for pair in LENSES.windows(2) {
            assert!(pair[0].focal_mm <= pair[1].focal_mm, "unsorted");
        }
    }

    const XPD_MIN: u16 = 200;
    const XPD_MAX: u16 = 4095;

    #[test]
    fn known_lens_prefills_expected_value() {
        let e = LENSES.iter().find(|e| e.name.contains("W-Nikkor 1:3.5 f=3.5cm")).unwrap();
        assert_eq!(e.focal_mm, 35);
        assert_eq!(e.xpd, 351);
    }
}
""")

if __name__ == "__main__":
    main()
