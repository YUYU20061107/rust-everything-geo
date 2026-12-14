"""Additional numerical oracles; run from envi/ using Python GDAL + NumPy."""
from fractions import Fraction
from pathlib import Path
import json
import subprocess
import sys
import tempfile

import numpy as np
from osgeo import gdal, osr

gdal.UseExceptions()
cli = Path(sys.argv[1] if len(sys.argv) > 1 else "target/release/geo-classify").resolve()
crs = osr.SpatialReference()
crs.ImportFromEPSG(32649)
affine = (615240, 10, 0, 2563200, 0, -10)


def create(name, array):
    bands, height, width = array.shape
    ds = gdal.GetDriverByName('GTiff').Create(str(name), width, height, bands, gdal.GDT_Float64)
    ds.SetGeoTransform(affine)
    ds.SetProjection(crs.ExportToWkt())
    ds.SetMetadataItem("AREA_OR_POINT", "Point")
    for idx, data in enumerate(array, start=1):
        band = ds.GetRasterBand(idx)
        band.SetNoDataValue(-9999)
        band.WriteArray(data)
    ds = None


def classify(name, array, k):
    src = work / (name + ".tif")
    dst = work / (name + "-labels.tif")
    create(src, array)
    response = subprocess.run([cli, src, dst, "--k", str(k)], capture_output=True, check=True)
    report = json.loads(response.stdout)
    assert response.stdout == Path(str(dst) + ".json").read_bytes()
    assert report["fixed_point_verified"] and report["converged"]
    ds = gdal.Open(str(dst))
    assert ds.GetMetadataItem("AREA_OR_POINT") == "Point"
    assert ds.GetGeoTransform() == affine and ds.GetSpatialRef().IsSame(crs)
    return ds.ReadAsArray(), report


with tempfile.TemporaryDirectory(dir=".") as tmp:
    work = Path(tmp)
    # Exact rational sorted one-dimensional split independent of Lloyd iterations.
    scalars = [0, 5, Fraction(21, 4), 10, 10]
    costs = []
    for split in range(1, len(scalars)):
        groups = (scalars[:split], scalars[split:])
        means = [sum(map(Fraction, group)) / len(group) for group in groups]
        costs.append(sum((v - m)**2 for group, m in zip(groups, means) for v in group))
    cut = costs.index(min(costs)) + 1
    result, report = classify("fixed", np.asarray([[scalars]], dtype=np.float64), 2)
    assert result.tolist() == [[1] * cut + [2] * (len(scalars) - cut)]
    assert report["centers_before_merge"] == [[float(Fraction(41, 12))], [10.0]]
    print(f"PASS exact 1-D oracle: split after pixel {cut}.")

    # 1,048,576 pixels, four channels, three distinct spectra with structured
    # variation and per-band invalidity. Class IDs are intentionally not assumed.
    row, col = np.indices((1024, 1024), dtype=np.int32)
    group = (row // 47 + col // 61) % 3
    prototypes = np.array([[100, 115, 95, 80], [330, 80, 190, 260], [60, 260, 410, 600]])
    cube = prototypes[group].transpose((2, 0, 1)).astype(np.float64)
    for i in range(4):
        cube[i] += ((row * (i+1) + col * (3+i)) % 11) - 5
    cube[0, ::13, ::5] = -9999
    cube[3, ::7, ::29] = np.nan
    valid = (np.isfinite(cube) & (cube != -9999)).all(axis=0)
    result, report = classify("large", cube, 3)
    assert np.array_equal(result > 0, valid)
    ids = []
    for i in range(3):
        members = valid & (group == i)
        labels = np.unique(result[members])
        assert len(labels) == 1
        c = labels.item()
        ids.append(c)
        assert report["pixel_counts"][c-1] == int(members.sum())
        assert np.array_equal(np.mean(cube[:, members], axis=1), report["centers_before_merge"][c-1])
    assert sorted(ids) == [1, 2, 3]
    print(f"PASS synthetic 1024x1024x4: {int(valid.sum())} valid, "
          f"{int((~valid).sum())} masked; every label, centroid and count verified.")
