"""Independent known-answer windows and optional Linux constrained-memory test."""
import json
import random
import struct
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

# Decoded XYZ, class, synthetic, key point, withheld; computed by hand, not read from LAS.
ROWS = [(99,-43,10.5,2,0,0,0), (100,-40,10,2,1,0,0), (101,-36,9.5,5,0,1,0),
        (101,-36,12,5,0,0,1), (103,-39,10.125,31,1,1,1), (98,-42,9.75,0,0,0,0)]
SAMPLE = Path(__file__).resolve().parent.parent / "fixtures" / "sample.las"


def extent(rows):
    if not rows:
        return None
    return [fn(p[i] for p in rows) for fn in (min,max) for i in range(3)]


def oracle(binary):
    rng = random.Random(39)
    for case in range(64):
        axes = [(97,98,99,100,101,103,104), (-44,-43,-42,-40,-39,-36,-35), (9,9.5,9.75,10.125,10.5,12,13)]
        dim = 3 if case % 2 else 2
        pairs = [sorted(rng.choices(values,k=2)) for values in axes[:dim]]
        lo, hi = zip(*pairs)
        b = list(lo + hi)
        reject = bool((case // 2) % 2)
        keep = [p for p in ROWS if not(reject and p[-1]) and all(lo[j]<=p[j]<=hi[j] for j in range(dim))]
        args = [binary,SAMPLE,"--bbox", ",".join(map(str,b))]
        if reject:
            args.append("--exclude-withheld")
        got = json.loads(subprocess.check_output(args))
        counts = Counter(p[3] for p in keep)
        assert got["selected_points"] == len(keep) and got["total_points"] == len(ROWS)
        assert got["class_histogram"] == [counts[i] for i in range(32)]
        assert got["file_bounds"] == extent(ROWS) and got["bounds"] == extent(keep)
        assert got["selected_flags"] == {name:sum(p[k] for p in keep)
            for k,name in enumerate(("synthetic","key_point","withheld"),4)}
        assert got["header_bounds_match"] and got["header_returns_match"]
    print("PASS 64 predetermined independent XY/XYZ window checks, counts, flags, classes and bounds")


def stress(binary):
    import resource
    def limit():
        resource.setrlimit(resource.RLIMIT_AS, (16*1024*1024,)*2)
    with tempfile.TemporaryDirectory() as d:
        raw = SAMPLE.read_bytes()
        header = bytearray(raw[:227])
        factor = 200_000
        struct.pack_into("<6I",header,107,6*factor,5*factor,factor,0,0,0)
        p = Path(d) / "stream.las"
        with p.open("wb") as f:
            f.write(header)
            block=raw[227:]*1000
            for _ in range(factor//1000):
                f.write(block)
        data = json.loads(subprocess.check_output([binary,p,"--bbox","99,-43,101,-36",
                                                    "--exclude-withheld"],preexec_fn=limit))
        assert data["selected_points"]==3*factor and data["total_points"]==6*factor
        assert data["class_histogram"][2]==2*factor
        assert data["class_histogram"][5]==factor
        assert data["header_returns_match"]
        print("PASS Linux 16 MiB address-space cap: 1,200,000 points -> 600,000 selected")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    oracle(binary)
    if "--stress" in sys.argv:
        stress(binary)
