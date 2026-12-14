"""Reproduce the bundled synthetic LAS; standard Python only. No external data."""
from pathlib import Path
import struct

# Signed integer coordinates, low-five-bit class, LAS classification flags, return, total.
POINTS = [(-4, -6,  4,  2,    0, 1, 2),
          ( 0,  0,  0,  2, 0x20, 2, 2),
          ( 4,  8, -4,  5, 0x40, 1, 1),
          ( 4,  8, 16,  5, 0x80, 1, 1),
          (12,  2,  1, 31, 0xE0, 1, 1),
          (-8, -4, -2,  0,    0, 1, 1)]
SCALE = (0.25, 0.5, 0.125)
OFFSET = (100.0, -40.0, 10.0)


def to_las(path):
    h = bytearray(227)
    h[:4] = b"LASF"
    h[24:26] = bytes((1, 2))
    h[26:26+5] = b"OTHER"
    h[58:58+9] = b"geo-point"
    struct.pack_into("<HHH I I B H I", h, 90, 1, 2025, 227, 227, 0, 0, 20, 6)
    struct.pack_into("<5I", h, 111, 5,1,0,0,0)
    struct.pack_into("<12d", h, 131, *SCALE, *OFFSET, 103,98,-36,-43,12,9.5)
    with path.open("wb") as stream:
        stream.write(h)
        for x,y,z,cls,flags,ret,total in POINTS:
            stream.write(struct.pack("<iiiHBBbBH", x,y,z,10,ret|(total<<3),cls|flags,0,0,1))


if __name__ == "__main__":
    to_las(Path(__file__).with_name("sample.las"))
