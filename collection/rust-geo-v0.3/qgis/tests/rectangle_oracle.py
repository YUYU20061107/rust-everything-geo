"""Independent lattice-cell overlay oracle. Standard library; no GDAL geometry API."""
import json
from pathlib import Path
import random
import subprocess
import sys
import tempfile

def rectangles(rng, max_count):
    slots = []
    for _ in range(rng.randint(1, max_count)):
        if slots and rng.random() < 0.3:
            slots.append(rng.choice(slots))
            continue
        a, b = sorted(rng.sample(range(10), 2))
        c, d = sorted(rng.sample(range(10), 2))
        slots.append((a, b, c, d))
    return slots

def polygon(r, index):
    a, b, c, d = r
    ring = [(a,c), (b,c), (b,d), (a,d), (a,c)]
    return {"type":"Feature","properties":{"label":str(index)},
            "geometry":{"type":"Polygon","coordinates":[ring]}}

def cells(r):
    a, b, c, d = r
    return {(x,y) for x in range(a,b) for y in range(c,d)}

def main(binary, n):
    rng = random.Random(20261214)
    for case in range(n):
        source, masks, zones = [rectangles(rng, k) for k in (5, 4, 6)]
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            args = [str(binary)]
            for index, rows in enumerate([source, masks, zones]):
                layer = folder / f"{index}.geojson"
                layer.write_text(json.dumps({"type":"FeatureCollection",
                    "features":[polygon(r,i) for i,r in enumerate(rows)]}))
                args.append(str(layer))
            args += ["4326", str(folder / "result.gpkg")]
            run = subprocess.run(args, capture_output=True, text=True)
            assert run.returncode == 0, (case,source,masks,zones,run.stderr)
            got = json.loads(run.stdout)
            merged_mask = set().union(*map(cells,masks))
            clipped = [cells(s) & merged_mask for s in source]
            hits = [part & cells(z) for part in clipped for z in zones]
            expected = {
                "clipped": sum(bool(c) for c in clipped),
                "features": sum(bool(h) for h in hits),
                "sum_planar_area_crs_units_squared": sum(map(len,hits)),
                "union_planar_area_crs_units_squared": len(set().union(*hits)),
            }
            assert expected.items() <= got.items(), (case,source,masks,zones,expected,got)
    print(f"PASS: {n} deterministic overlay cases; oracle counts integer cells, no geometry library")

if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), int(sys.argv[2]) if len(sys.argv)>2 else 24)
