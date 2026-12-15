#!/usr/bin/env python3
"""Regenerate the bundled Lucide alpha atlas from the original Figma SVG exports.

Requires librsvg-2, libcairo and Pillow. No network access or SVG downloads.
72 px cells keep the small toolbar symbols sharp even on high-DPI screens.
"""
from ctypes import CDLL, POINTER, Structure, c_char_p, c_double, c_int, c_void_p
from pathlib import Path
import tempfile

from PIL import Image

ROOT = Path(__file__).resolve().parents[1] / "assets" / "workbench"
NAMES = ['File', 'Undo2', 'Redo2', 'Save', 'Search', 'SquarePen', 'ArrowUpFromLine', 'Rotate3D', 'Route', 'Layers', 'CircleDot', 'Radius', 'Triangle', 'Grid2X2', 'UnfoldHorizontal', 'SquareDashed', 'Axis3D', 'Ruler', 'ScanLine', 'Upload', 'Box', 'SlidersHorizontal', 'Orbit', 'Hand', 'ZoomIn', 'Maximize', 'LayoutGrid', 'Minus', 'Square', 'Circle', 'Check', 'Scissors']
SIDE = 72
COLS = 8


class Rect(Structure):
    _fields_ = [(name, c_double) for name in ("x", "y", "w", "h")]


rs = CDLL("librsvg-2.so.2")
cr = CDLL("libcairo.so.2")
g = CDLL("libgobject-2.0.so.0")


def bind(lib, name, args, restype=None):
    f = getattr(lib, name)
    f.argtypes = args
    f.restype = restype
    return f


surface_new = bind(cr, "cairo_image_surface_create", [c_int, c_int, c_int], c_void_p)
context_new = bind(cr, "cairo_create", [c_void_p], c_void_p)
surface_png = bind(cr, "cairo_surface_write_to_png", [c_void_p, c_char_p], c_int)
destroy = bind(cr, "cairo_destroy", [c_void_p])
surface_destroy = bind(cr, "cairo_surface_destroy", [c_void_p])
handle_new = bind(rs, "rsvg_handle_new_from_file", [c_char_p, c_void_p], c_void_p)
render = bind(rs, "rsvg_handle_render_document", [c_void_p, c_void_p, POINTER(Rect), c_void_p], c_int)
unref = bind(g, "g_object_unref", [c_void_p])

rows = (len(NAMES) + COLS - 1) // COLS
atlas = Image.new("RGBA", (SIDE * COLS, SIDE * rows), (255, 255, 255, 0))

with tempfile.TemporaryDirectory() as scratch:
    path = Path(scratch) / "icon.png"
    for i, name in enumerate(NAMES):
        source = ROOT / "lucide" / (name + ".svg")
        handle = handle_new(bytes(source), None)
        assert handle, source
        surface = surface_new(0, SIDE, SIDE)
        context = context_new(surface)
        try:
            assert render(handle, context, Rect(0, 0, SIDE, SIDE), None), source
            assert surface_png(surface, bytes(path)) == 0, source
            with Image.open(path) as raw:
                alpha = raw.convert("RGBA").getchannel("A")
            assert alpha.getbbox() is not None, source
            icon = Image.new("RGBA", (SIDE, SIDE), (255, 255, 255, 0))
            icon.putalpha(alpha)
            atlas.paste(icon, ((i % COLS) * SIDE, (i // COLS) * SIDE))
        finally:
            destroy(context)
            surface_destroy(surface)
            unref(handle)

atlas.save(ROOT / "lucide.png", optimize=True)
