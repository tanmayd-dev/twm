#!/usr/bin/env python3
"""Generate TwmPixel (proportional UI) and TwmPixelMono (fixed-pitch) TTF fonts."""

import os
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

# 5-bit-wide x 7-row bitmaps matching twm-shell/src/ui/render/primitives.rs
# Each integer represents a 5-pixel row (MSB = left, LSB = right).
GLYPHS_5X7 = {
    "0": [14, 17, 19, 21, 25, 17, 14],
    "1": [4, 12, 4, 4, 4, 4, 14],
    "2": [14, 17, 1, 2, 4, 8, 31],
    "3": [30, 1, 1, 14, 1, 1, 30],
    "4": [2, 6, 10, 18, 31, 2, 2],
    "5": [31, 16, 16, 30, 1, 1, 30],
    "6": [14, 16, 16, 30, 17, 17, 14],
    "7": [31, 1, 2, 4, 8, 8, 8],
    "8": [14, 17, 17, 14, 17, 17, 14],
    "9": [14, 17, 17, 15, 1, 1, 14],
    "A": [14, 17, 17, 31, 17, 17, 17],
    "B": [30, 17, 17, 30, 17, 17, 30],
    "C": [14, 17, 16, 16, 16, 17, 14],
    "D": [30, 17, 17, 17, 17, 17, 30],
    "E": [31, 16, 16, 30, 16, 16, 31],
    "F": [31, 16, 16, 30, 16, 16, 16],
    "G": [14, 17, 16, 23, 17, 17, 15],
    "H": [17, 17, 17, 31, 17, 17, 17],
    "I": [14, 4, 4, 4, 4, 4, 14],
    "J": [7, 2, 2, 2, 2, 18, 12],
    "K": [17, 18, 20, 24, 20, 18, 17],
    "L": [16, 16, 16, 16, 16, 16, 31],
    "M": [17, 27, 21, 21, 17, 17, 17],
    "N": [17, 25, 21, 19, 17, 17, 17],
    "O": [14, 17, 17, 17, 17, 17, 14],
    "P": [30, 17, 17, 30, 16, 16, 16],
    "Q": [14, 17, 17, 17, 21, 18, 13],
    "R": [30, 17, 17, 30, 20, 18, 17],
    "S": [15, 16, 16, 14, 1, 1, 30],
    "T": [31, 4, 4, 4, 4, 4, 4],
    "U": [17, 17, 17, 17, 17, 17, 14],
    "V": [17, 17, 17, 17, 17, 10, 4],
    "W": [17, 17, 17, 21, 21, 21, 10],
    "X": [17, 17, 10, 4, 10, 17, 17],
    "Y": [17, 17, 10, 4, 4, 4, 4],
    "Z": [31, 1, 2, 4, 8, 16, 31],
    "a": [0, 0, 14, 1, 15, 17, 15],
    "b": [16, 16, 30, 17, 17, 17, 30],
    "c": [0, 0, 14, 17, 16, 17, 14],
    "d": [1, 1, 15, 17, 17, 17, 15],
    "e": [0, 0, 14, 17, 31, 16, 14],
    "f": [6, 9, 8, 28, 8, 8, 8],
    "g": [0, 15, 17, 17, 15, 1, 14],
    "h": [16, 16, 30, 17, 17, 17, 17],
    "i": [4, 0, 12, 4, 4, 4, 14],
    "j": [2, 0, 6, 2, 2, 18, 12],
    "k": [16, 16, 18, 20, 24, 20, 18],
    "l": [12, 4, 4, 4, 4, 4, 14],
    "m": [0, 0, 26, 21, 21, 17, 17],
    "n": [0, 0, 30, 17, 17, 17, 17],
    "o": [0, 0, 14, 17, 17, 17, 14],
    "p": [0, 30, 17, 17, 30, 16, 16],
    "q": [0, 15, 17, 17, 15, 1, 1],
    "r": [0, 0, 22, 25, 16, 16, 16],
    "s": [0, 0, 15, 16, 14, 1, 30],
    "t": [8, 8, 28, 8, 8, 9, 6],
    "u": [0, 0, 17, 17, 17, 19, 13],
    "v": [0, 0, 17, 17, 17, 10, 4],
    "w": [0, 0, 17, 17, 21, 21, 10],
    "x": [0, 0, 17, 10, 4, 10, 17],
    "y": [0, 17, 17, 15, 1, 2, 12],
    "z": [0, 0, 31, 2, 4, 8, 31],
    "-": [0, 0, 0, 31, 0, 0, 0],
    "_": [0, 0, 0, 0, 0, 0, 31],
    "+": [0, 4, 4, 31, 4, 4, 0],
    "=": [0, 0, 31, 0, 31, 0, 0],
    ":": [0, 4, 4, 0, 4, 4, 0],
    ";": [0, 4, 4, 0, 4, 4, 8],
    ".": [0, 0, 0, 0, 0, 12, 12],
    ",": [0, 0, 0, 0, 4, 4, 8],
    "'": [4, 4, 8, 0, 0, 0, 0],
    '"': [10, 10, 20, 0, 0, 0, 0],
    "`": [8, 4, 2, 0, 0, 0, 0],
    "/": [1, 2, 2, 4, 8, 8, 16],
    "\\": [16, 8, 8, 4, 2, 2, 1],
    "[": [14, 8, 8, 8, 8, 8, 14],
    "]": [14, 2, 2, 2, 2, 2, 14],
    "{": [6, 8, 8, 16, 8, 8, 6],
    "}": [12, 2, 2, 1, 2, 2, 12],
    "(": [2, 4, 8, 8, 8, 4, 2],
    ")": [8, 4, 2, 2, 2, 4, 8],
    "<": [2, 4, 8, 16, 8, 4, 2],
    ">": [8, 4, 2, 1, 2, 4, 8],
    "%": [25, 25, 2, 4, 8, 19, 19],
    "#": [10, 31, 10, 10, 31, 10, 0],
    "&": [12, 18, 20, 8, 21, 18, 13],
    "$": [4, 15, 20, 14, 5, 30, 4],
    "^": [4, 10, 17, 0, 0, 0, 0],
    "@": [14, 17, 23, 21, 23, 16, 14],
    "*": [0, 21, 14, 31, 14, 21, 0],
    "!": [4, 4, 4, 4, 4, 0, 4],
    "?": [14, 17, 2, 4, 4, 0, 4],
    "|": [4, 4, 4, 4, 4, 4, 4],
    "~": [0, 0, 10, 21, 0, 0, 0],
    " ": [0] * 7,
    # Extended Unicode / UI glyphs
    "\u2600": [4, 21, 14, 31, 14, 21, 4],     # ☀
    "\u266a": [6, 5, 4, 4, 12, 28, 12],     # ♪
    "\u00d7": [0, 17, 10, 4, 10, 17, 0],    # ×
    "\u26a1": [6, 12, 30, 6, 12, 24, 16],   # ⚡
    "\u25ae": [4, 14, 10, 14, 14, 14, 14],  # ▮
    "\u25f7": [14, 21, 21, 23, 17, 17, 14], # ◷
    "\u2022": [0, 0, 14, 14, 14, 0, 0],     # •
    "\u2026": [0, 0, 0, 0, 0, 0, 21],       # …
    "\u2013": [0, 0, 0, 31, 0, 0, 0],       # –
    "\u2014": [0, 0, 0, 31, 0, 0, 0],       # —
    "\u2190": [0, 4, 8, 31, 8, 4, 0],       # ←
    "\u2192": [0, 4, 2, 31, 2, 4, 0],       # →
    "\u2191": [4, 14, 21, 4, 4, 4, 4],      # ↑
    "\u2193": [4, 4, 4, 4, 21, 14, 4],      # ↓
    "\u2713": [0, 1, 2, 4, 20, 8, 0],       # ✓
    "\u2717": [0, 17, 10, 4, 10, 17, 0],    # ✗
    "\u00b0": [12, 18, 18, 12, 0, 0, 0],    # °
    "\u00f7": [0, 4, 0, 31, 0, 4, 0],       # ÷
    "\u00b1": [4, 4, 31, 4, 4, 0, 31],      # ±
    "\u2018": [4, 8, 8, 0, 0, 0, 0],        # ‘
    "\u2019": [4, 4, 8, 0, 0, 0, 0],        # ’
    "\u201c": [10, 20, 20, 0, 0, 0, 0],     # “
    "\u201d": [10, 10, 20, 0, 0, 0, 0],     # ”
}

DESCENDERS = {"g", "j", "p", "q", "y"}

PX_W = 100
PX_H = 100
MONO_ADV = 600


def glyph_bounds(rows, bold=False):
    min_c, max_c = 5, -1
    for bits in rows:
        if bold:
            bits = bits | ((bits >> 1) & 0x1f)
        for col in range(5):
            if bits & (1 << (4 - col)):
                min_c = min(min_c, col)
                max_c = max(max_c, col)
    if max_c < min_c:
        return None
    return min_c, max_c


def draw_bitmap_glyph(rows, y_offset_px=0, x_shift_px=0, bold=False):
    pen = TTGlyphPen(None)
    for row_idx, bits in enumerate(rows):
        if bold:
            bits = bits | ((bits >> 1) & 0x1f)
        y_top = (7 - row_idx - y_offset_px) * PX_H
        y_bot = y_top - PX_H
        col = 0
        while col < 5:
            if bits & (1 << (4 - col)):
                start = col
                while col < 5 and (bits & (1 << (4 - col))):
                    col += 1
                x0 = (start - x_shift_px) * PX_W
                x1 = (col - x_shift_px) * PX_W
                pen.moveTo((x0, y_bot))
                pen.lineTo((x1, y_bot))
                pen.lineTo((x1, y_top))
                pen.lineTo((x0, y_top))
                pen.closePath()
            else:
                col += 1
    return pen.glyph()


def build_font(out_path, family="TwmPixel", bold=False, monospace=False):
    glyph_order = [".notdef"]
    cmap = {}
    glyf_map = {}
    metrics = {}

    notdef_rows = [31, 17, 17, 17, 17, 17, 31]
    glyf_map[".notdef"] = draw_bitmap_glyph(notdef_rows, 0, 0, bold)
    metrics[".notdef"] = (MONO_ADV, 0)

    for ch, rows in GLYPHS_5X7.items():
        code = ord(ch)
        gname = f"uni{code:04X}"
        glyph_order.append(gname)
        cmap[code] = gname
        y_off = 2 if ch in DESCENDERS else 0
        if monospace or ch == " ":
            x_shift = 0
            adv = MONO_ADV if monospace else 350
            lsb = 0
        else:
            bounds = glyph_bounds(rows, bold)
            if bounds is None:
                x_shift = 0
                adv = 350
                lsb = 0
            else:
                min_c, max_c = bounds
                width_cols = (max_c - min_c + 1)
                # Shift glyph so its left edge starts at +50 units (half-pixel breathing room)
                x_shift = min_c
                adv = (width_cols * PX_W) + 120
                lsb = 0
        glyf_map[gname] = draw_bitmap_glyph(rows, y_off, x_shift, bold)
        metrics[gname] = (adv, lsb)

    style = "Bold" if bold else "Regular"
    fb = FontBuilder(1000, isTTF=True)
    fb.setupGlyphOrder(glyph_order)
    fb.setupCharacterMap(cmap)
    fb.setupGlyf(glyf_map)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable({
        "familyName": family,
        "styleName": style,
        "uniqueFontIdentifier": f"{family}-{style}",
        "fullName": f"{family} {style}",
        "psName": f"{family}-{style}",
        "version": "Version 1.1",
    })
    fb.setupOS2(
        sTypoAscender=800,
        sTypoDescender=-200,
        sTypoLineGap=150,
        usWinAscent=800,
        usWinDescent=200,
        sxHeight=500,
        sCapHeight=700,
        usWeightClass=700 if bold else 400,
        fsSelection=(1 << 5) if bold else (1 << 6),
    )
    fb.setupPost(isFixedPitch=monospace)
    fb.setupHead(unitsPerEm=1000, macStyle=(1 if bold else 0))
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    fb.save(out_path)
    print(f"Wrote {out_path}")


if __name__ == "__main__":
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    fonts_dir = os.path.join(root, "assets/fonts")
    build_font(os.path.join(fonts_dir, "TwmPixel-Regular.ttf"), family="TwmPixel", bold=False, monospace=False)
    build_font(os.path.join(fonts_dir, "TwmPixel-Bold.ttf"), family="TwmPixel", bold=True, monospace=False)
    build_font(os.path.join(fonts_dir, "TwmPixelMono-Regular.ttf"), family="TwmPixelMono", bold=False, monospace=True)
    build_font(os.path.join(fonts_dir, "TwmPixelMono-Bold.ttf"), family="TwmPixelMono", bold=True, monospace=True)
