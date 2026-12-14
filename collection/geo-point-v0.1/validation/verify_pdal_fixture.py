"""Compare geo-point results to an independent laspy reader; Python requires numpy and laspy."""
from pathlib import Path
import argparse
import hashlib
import json
import subprocess
import urllib.request

import laspy
import numpy as np

REF = "95bedea9bc7ec8dd1d5905dcea9fa641225a8266"
URI = f"https://raw.githubusercontent.com/PDAL/PDAL/{REF}/test/data/las/1.2-with-color.las"
SHA = "1d3e00eae856bffa6e55778dbfc05bdedc992504c64dbf366d5fd2eb6489ee45"
p = argparse.ArgumentParser()
p.add_argument("exe", type=Path)
p.add_argument("sample", type=Path)
p.add_argument("--fetch", action="store_true")
args = p.parse_args()
if args.fetch:
    with urllib.request.urlopen(URI, timeout=30) as response, args.sample.open("xb") as dest:
        dest.write(response.read(100000))
assert hashlib.sha256(args.sample.read_bytes()).hexdigest() == SHA, "unexpected input SHA-256"
las = laspy.read(args.sample)
xyz = np.column_stack((las.x, las.y, las.z))
k = np.asarray(las.classification)
withheld = np.asarray(las.withheld).astype(bool)
mask_all = np.ones(len(xyz),bool)
min_ = np.quantile(xyz,0.26,axis=0).round(8)
max_ = np.quantile(xyz,0.74,axis=0).round(8)
crop = np.logical_and(np.all(xyz>=min_,axis=1), np.all(xyz<=max_,axis=1))
b = ",".join(format(float(v),".17g") for v in [*min_,*max_])
for name, opts, keep in [("full",[],mask_all),("crop",["--bbox",b],crop),
                         ("crop and filter withheld",["--bbox",b,"--exclude-withheld"],crop & ~withheld)]:
    cli = subprocess.check_output([str(args.exe.resolve()), str(args.sample.resolve()), *opts],text=True)
    r = json.loads(cli)
    assert r["total_points"] == len(xyz)
    assert r["selected_points"] == int(keep.sum())
    expected = np.bincount(k[keep],minlength=32)
    assert np.array_equal(r["class_histogram"],expected)
    if keep.any():
        assert np.allclose(r["bounds"], np.r_[xyz[keep].min(axis=0),xyz[keep].max(axis=0)],rtol=0,atol=1e-8)
    assert r["file_returns_1_to_5"] == np.bincount(np.asarray(las.return_number),minlength=6)[1:6].tolist()
    counts = {int(c): int(n) for c,n in zip(*np.unique(k[keep],return_counts=True))}
    print(f"{name}: {int(keep.sum())}/{len(xyz)}, classes {counts}")
print("PASS: classification, crop counts and selected bounds match independent laspy reader")
