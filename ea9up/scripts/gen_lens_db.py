#!/usr/bin/env python3
"""Generate ea9up/core/lens.json from Christoph Breitkopf's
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
# (single-value zooms: the source measures at the long end)
MANUAL = {
    "Zoom-Nikkor ED 4.5/50-300": 300,
    "Nikon Series E 3.5/75-150": 150,
    "Zoom-Nikkor 3.5/50-135": 135,
    # names as of the 2026-12 page redesign ("A-Bmm f/x.x" format)
    "Nikon Series E 75-150mm f/3.5": 150,
    "Zoom-Nikkor 50-135mm f/3.5": 135,
    "Zoom-Nikkor ED 50-300mm f/4.5": 300,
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
    # value column follows the table header: the exit-pupil column moved
    # when the page gained Manufacturer/Mount columns (2026-12); locate it
    # by header text, falling back to the old position 1.
    val_col = 1
    out = []
    for row in p.rows:
        cs = [re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", "", c))).strip() for c in row]
        if len(cs) < 2:
            continue
        if cs[0] == "Lens":
            for i, c in enumerate(cs):
                if "Exit pupil" in c or c == "Infinity":
                    val_col = i
            continue
        name, val = cs[0], cs[val_col] if val_col < len(cs) else ""
        if val in ("", "N/A", "no data") or "Exit pupil" in val:
            continue
        val = val.lstrip("~").strip()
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
        # MANUAL wins: the f/x.x fallback regex can misfire on new-format
        # zoom names ("Nikon Series E 75-150mm f/3.5" -> 3.5)
        focals = ([float(MANUAL[name])] if name in MANUAL else []) or extract(name)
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

    import json
    import os
    out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "core", "lens.json")
    with open(out, "w", encoding="utf-8") as w:
        json.dump(
            [{"name": n, "focal_mm": f, "xpd": v} for n, f, v in entries],
            w, ensure_ascii=False, indent=1,
        )
        w.write("\n")

if __name__ == "__main__":
    main()
