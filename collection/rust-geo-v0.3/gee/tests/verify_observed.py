"""Deterministic independent oracle: only Python stdlib and GDAL are required."""
import hashlib
import json
import pathlib
import random
import statistics
import struct
import subprocess
import sys
import tempfile

from osgeo import gdal, osr

gdal.UseExceptions()
exe = pathlib.Path(sys.argv[1]).resolve()
width, height = 97, 53
length = width * height
rng = random.Random(75108)
crs = osr.SpatialReference()
crs.ImportFromEPSG(4326)
gt = (113.0, 0.0001, 0.0, 22.8, 0.0, -0.0001)
nd = -9999
ids = ["cloud", "雪", "🌊", "clear", "B40", "shade", "A01"]
scenes = {}
for name in ids:
    a = [rng.choice([nd, rng.randint(-20, 180)]) for _ in range(length)]
    b = [rng.choice([nd, rng.randint(-80, 130)]) for _ in range(length)]
    qa = [rng.choice([4, 4, 5, 6, 6, 9, 3]) for _ in range(length)]
    scenes[name] = (a, b, qa)

# Include a mathematically exact two-observation tie whose floating-point
# midpoint rounds to the second value: the first must still win by default.
for i, (a, b, qa) in enumerate(scenes.values()):
    a[0], b[0], qa[0] = (1.0000000000000002 if i == 0 else 1.0), 0.0, (4 if i < 2 else 9)
    a[1], b[1], qa[1] = 7, 10, 9
    a[2], b[2], qa[2] = 9, 8, 4

def write(path, values):
    ds = gdal.GetDriverByName("GTiff").Create(str(path), width, height, 1, gdal.GDT_Float64)
    ds.SetProjection(crs.ExportToWkt())
    ds.SetGeoTransform(gt)
    band = ds.GetRasterBand(1)
    band.SetNoDataValue(nd)
    band.WriteRaster(0, 0, width, height, struct.pack(f"={length}d", *values),
                     buf_type=gdal.GDT_Float64)

def read(path):
    ds = gdal.Open(str(path))
    assert ds.GetGeoTransform() == gt
    assert ds.GetSpatialRef().GetAuthorityCode(None) == "4326"
    assert ds.RasterCount == 2
    return [struct.unpack(f"={length}d", ds.GetRasterBand(i).ReadRaster(buf_type=gdal.GDT_Float64)) for i in (1, 2)]

def expected(pixel, mode):
    candidates = [(name, x[pixel], y[pixel]) for name, (x, y, qa) in scenes.items()
                  if qa[pixel] in (4,5,6) and x[pixel] != nd and y[pixel] != nd]
    if not candidates:
        return (nd, nd, 0, 0)
    if mode == "id":
        candidates.sort()
    reference = [statistics.median(row[i] for row in candidates) for i in (1,2)]
    def distance(row):
        if len(candidates) == 2:
            return 0
        return sum((x-y)**2 for x,y in zip(row[1:],reference))
    name, a, b = min(candidates, key=distance)
    return (a, b, ids.index(name)+1, len(candidates))

with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).resolve().parents[1]/"target") as tmp:
    root = pathlib.Path(tmp)
    items = []
    for i, (name, values) in enumerate(scenes.items()):
        assets = {}
        for key, band in zip(["B04", "B08", "SCL"], values):
            filename = f"asset-{i}-{key}.tif"
            write(root / filename, band)
            assets[key] = {"href": filename}
        items.append({"type":"Feature", "stac_version":"1.0.0", "id":name,
                      "bbox":[113,22.79,113.01,22.8],
                      "properties":{"datetime":f"2025-01-{i+1:02d}T00:00:00Z"},
                      "assets":assets})
    path = root / "items.json"
    path.write_text(json.dumps({"type":"FeatureCollection","features":items}))
    for mode in ("first","id"):
        out = root/f"{mode}.tif"
        subprocess.run([str(exe), str(path), str(out), "--start","2025-01-01","--end","2025-02-01",
                        "--bbox","113,22,114,23","--paired-band","B08","--tie-break",mode], check=True)
        source = read(str(out)+".provenance.tif")
        result = list(zip(*read(out), *source))
        manifest = pathlib.Path(str(out)+".json")
        metadata = json.loads(manifest.read_text())
        assert [r["id"] for r in metadata["items"]] == ids
        assert len(metadata["receipts"]["inputs"]) == 22
        for entry in metadata["receipts"]["inputs"] + metadata["receipts"]["outputs"]:
            f = root / entry["path"]
            assert hashlib.sha256(f.read_bytes()).hexdigest() == entry["sha256"]
        for pixel, actual in enumerate(result):
            oracle = expected(pixel, mode)
            assert actual == oracle, (pixel, actual, oracle)
        subprocess.run([str(exe),"--verify",str(manifest)],check=True)
        print(f"PASS {mode}: {length} paired spectra, winning scene IDs, shared counts, hashes")
