"""Independent NumPy verification of every pixel in the real 64x64 fixture."""
import json
import pathlib
import sys

import numpy as np
from osgeo import gdal

gdal.UseExceptions()
root = pathlib.Path(sys.argv[1])
composite = pathlib.Path(sys.argv[2])
classes = pathlib.Path(sys.argv[3])
report = json.loads(pathlib.Path(str(composite)+".json").read_text())


def read(path):
    ds = gdal.Open(str(path))
    return ds.ReadAsArray(), ds.GetGeoTransform(), ds.GetSpatialRef().GetAuthorityCode(None)


output, gt, epsg = read(composite)
provenance, pgt, pepsg = read(str(composite)+".provenance.tif")
labels, cgt, cepsg = read(classes)
assert epsg == pepsg == cepsg == "32610" and gt == pgt == cgt
assert output.shape == provenance.shape == (2,64,64)
ids = [i["id"] for i in report["items"]]
entries = {i["id"]:i for i in json.loads((root/"items.json").read_text())["features"]}
obs = np.stack([np.stack([read(root/entries[i]["assets"][b]["href"])[0]
                         for b in ("B04","B08","SCL")]) for i in ids])
checked = 0
chosen_hist = {}
separate_not_observed = 0
for y,x in np.ndindex(64,64):
    spect = obs[:,:2,y,x]
    keep = np.flatnonzero(np.isin(obs[:,2,y,x],[4,5,6]) & np.all(np.isfinite(spect)&(spect!=-9999),axis=1))
    chosen, n = map(int, provenance[:,y,x])
    assert n == len(keep), (x,y,n,keep)
    if not n:
        assert chosen == 0 and labels[y,x] == 0 and np.all(output[:,y,x] == -9999)
        continue
    assert chosen > 0 and chosen-1 in keep
    data = spect[keep]
    center = np.median(data,axis=0)
    dist = np.linalg.norm(data-center,axis=1)
    assert np.linalg.norm(spect[chosen-1]-center) <= min(dist)+1e-12
    assert np.array_equal(output[:,y,x],spect[chosen-1]) and labels[y,x] > 0
    if not np.any(np.all(np.isclose(data,center,rtol=0,atol=1e-12),axis=1)):
        separate_not_observed += 1
    chosen_hist[ids[chosen-1]] = chosen_hist.get(ids[chosen-1],0)+1
    checked += 1
res={"pixels":4096,"trace_verified":checked,"nodata":4096-checked,
     "coordinatewise_median_not_observed":separate_not_observed,
     "selected_scene_pixels":chosen_hist,
     "shared_counts":{str(int(k)):int(v) for k,v in zip(*np.unique(provenance[1],return_counts=True))},
     "class_counts":{str(int(k)):int(v) for k,v in zip(*np.unique(labels,return_counts=True))}}
print(json.dumps(res,indent=2,ensure_ascii=False))
