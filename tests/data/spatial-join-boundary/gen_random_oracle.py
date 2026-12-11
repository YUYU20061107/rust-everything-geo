#!/usr/bin/env python3
"""Independent oracle for the spatial-join boundary tests: 10,000 random points vs the Z10/Z20 pair.

Points: numpy seed 20261208, uniform over the two zones' extent, rounded
to millimetres (same quantisation as the PERF bench data). Expected
assignment by shapely/GEOS `contains` in the native UTM plane; expected
ambiguity flag by shapely distance to either zone's boundary < 1e-3 m.
Outputs (this directory): random_points.geojson, expected.csv.
Run with the p2 oracle venv python (shapely 2.2.0).
"""
import csv
import json
import os

import numpy as np
from shapely.geometry import Point, Polygon

HERE = os.path.dirname(os.path.abspath(__file__))
EPS = 1e-3
z10 = Polygon([(600000, 2501000), (601000, 2501000), (601000, 2502000), (600000, 2502000)])
z20 = Polygon([(600000, 2502000), (601000, 2502000), (601000, 2503000), (600000, 2503000)])
zones = [("Z10", z10), ("Z20", z20)]

rng = np.random.default_rng(20261208)
xs = np.round(rng.uniform(600000, 601000, 10_000), 3)
ys = np.round(rng.uniform(2501000, 2503000, 10_000), 3)

feats = []
rows = []
n_flag = 0
for i, (x, y) in enumerate(zip(xs, ys)):
    p = Point(float(x), float(y))
    zone = ""
    for name, z in zones:
        if z.contains(p):
            zone = name
            break
    dist = min(p.distance(z.boundary) for _, z in zones)
    amb = 1 if dist < EPS else 0
    n_flag += amb
    feats.append({
        "type": "Feature",
        "geometry": {"type": "Point", "coordinates": [float(x), float(y)]},
        "properties": {"pid": i},
    })
    rows.append({"pid": i, "zone": zone, "ambiguous": amb, "dist_m": f"{dist:.6f}"})

with open(os.path.join(HERE, "random_points.geojson"), "w") as f:
    json.dump({
        "type": "FeatureCollection", "name": "random_points",
        "crs": {"type": "name", "properties": {"name": "EPSG:32649"}},
        "features": feats,
    }, f)
with open(os.path.join(HERE, "expected.csv"), "w", newline="") as f:
    w = csv.DictWriter(f, fieldnames=["pid", "zone", "ambiguous", "dist_m"])
    w.writeheader()
    w.writerows(rows)
print(f"10000 points, expected ambiguous={n_flag}")

# Near-boundary stress set: 2,000 points within +/-10 mm of the shared
# edge y=2502000 (millimetre-rounded), where the ambiguity band and the
# chord error both live. Same oracle rules.
rng2 = np.random.default_rng(777)
xs2 = np.round(rng2.uniform(600000, 601000, 2_000), 3)
ys2 = np.round(2502000 + rng2.uniform(-0.01, 0.01, 2_000), 3)
feats2 = []
rows2 = []
n_flag2 = 0
for i, (x, y) in enumerate(zip(xs2, ys2)):
    p = Point(float(x), float(y))
    zone = ""
    for name, z in zones:
        if z.contains(p):
            zone = name
            break
    dist = min(p.distance(z.boundary) for _, z in zones)
    amb = 1 if dist < EPS else 0
    n_flag2 += amb
    feats2.append({
        "type": "Feature",
        "geometry": {"type": "Point", "coordinates": [float(x), float(y)]},
        "properties": {"pid": i},
    })
    rows2.append({"pid": i, "zone": zone, "ambiguous": amb, "dist_m": f"{dist:.6f}"})
with open(os.path.join(HERE, "near_points.geojson"), "w") as f:
    json.dump({
        "type": "FeatureCollection", "name": "near_points",
        "crs": {"type": "name", "properties": {"name": "EPSG:32649"}},
        "features": feats2,
    }, f)
with open(os.path.join(HERE, "near_expected.csv"), "w", newline="") as f:
    w = csv.DictWriter(f, fieldnames=["pid", "zone", "ambiguous", "dist_m"])
    w.writeheader()
    w.writerows(rows2)
print(f"2000 near-boundary points, expected ambiguous={n_flag2}")
