# /// script
# dependencies = ["fonttools"]
# ///
"""Keep only the letters of the name from Outfit. Usage: name.py Outfit[wght].ttf"""

import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

font = instancer.instantiateVariableFont(TTFont(sys.argv[1]), {"wght": 650})
tool = subset.Subsetter(subset.Options(layout_features=["kern"], hinting=False))
tool.populate(text="ngbom")
tool.subset(font)
tighter = round(0.02 * font["head"].unitsPerEm)
for glyph, (advance, bearing) in font["hmtx"].metrics.items():
    font["hmtx"][glyph] = (advance - tighter, bearing)
out = Path(__file__).parent / "Name.ttf"
font.save(out)
print(out.name, out.stat().st_size, "bytes")
