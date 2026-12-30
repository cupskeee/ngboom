# /// script
# dependencies = ["fonttools"]
# ///
"""Subset Inter to Latin and make its fixed-width digits the default. Usage: subset.py SOURCE_DIR"""

import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

for weight in ("Medium", "SemiBold", "Bold"):
    font = TTFont(Path(sys.argv[1]) / f"Inter-{weight}.ttf")
    names = set(font.getGlyphOrder())
    for table in font["cmap"].tables:
        for code in range(ord("0"), ord("9") + 1):
            fixed = f"{table.cmap.get(code)}.tf"
            if fixed in names:
                table.cmap[code] = fixed
    options = subset.Options(layout_features=["kern"], hinting=False)
    tool = subset.Subsetter(options)
    tool.populate(unicodes=[*range(0x20, 0x17F), 0x2212, 0x2019, 0x201C, 0x201D, 0x2026])
    tool.subset(font)
    out = Path(__file__).parent / f"Inter-{weight}.ttf"
    font.save(out)
    widths = {font["hmtx"][font.getBestCmap()[ord(d)]][0] for d in "0123456789"}
    print(out.name, out.stat().st_size, "bytes, digit widths", widths)
