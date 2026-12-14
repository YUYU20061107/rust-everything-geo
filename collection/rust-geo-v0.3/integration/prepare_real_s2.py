"""Create a small readable Sentinel-2 L2A fixture from pinned Earth Search v1 Items.

Requires network (nine COG window reads), GDAL with curl, and Python osgeo+numpy.
Original imagery is not distributed in this package.
"""
from concurrent.futures import ThreadPoolExecutor
import json
import pathlib
import sys
import urllib.request

import numpy as np
from osgeo import gdal

IDS = (
    "S2B_10SEH_20250702_0_L2A",
    "S2C_10SEH_20250707_0_L2A",
    "S2B_10SEH_20250712_0_L2A",
)
BASE = "https://earth-search.aws.element84.com/v1/collections/sentinel-2-l2a/items/"
BOUNDS = (608200, 4264480, 608840, 4265120)  # EPSG:32610, 64x64 at 10 m
ND = -9999.0
F = ["red","nir","scl"]
gdal.UseExceptions()
gdal.SetConfigOption("GDAL_DISABLE_READDIR_ON_OPEN", "EMPTY_DIR")
gdal.SetConfigOption("CPL_VSIL_CURL_ALLOWED_EXTENSIONS", ".tif")
gdal.SetConfigOption("GDAL_HTTP_TIMEOUT", "18")


def fetch(item_id):
    with urllib.request.urlopen(BASE + item_id, timeout=15) as res:
        return json.load(res)


def extract(work):
    root, item, key = work
    asset = item["assets"][key]
    href = asset["href"]
    if not href.startswith("https://sentinel-cogs.s3.us-west-2.amazonaws.com/"):
        raise ValueError(f"Unexpected pinned asset host: {href}")
    band = asset["raster:bands"][0]
    data = gdal.Warp("", "/vsicurl/" + href, format="MEM", dstSRS="EPSG:32610",
                     outputBounds=BOUNDS, xRes=10, yRes=10, resampleAlg="near",
                     srcNodata=band["nodata"], dstNodata=band["nodata"])
    raw = data.ReadAsArray()
    assert raw.shape == (64,64)
    is_qa = key == "scl"
    if is_qa:
        assert band.get("scale",1) == 1 and band.get("offset",0) == 0
        result = raw
    else:
        result = np.where(raw != band["nodata"], raw.astype(np.float64) * band["scale"] + band["offset"], ND)
    name = f"{item['id']}_{key}.tif"
    dst = gdal.GetDriverByName("GTiff").Create(
        str(root/name), 64, 64, 1, gdal.GDT_Byte if is_qa else gdal.GDT_Float64,
        options=["COMPRESS=DEFLATE"]
    )
    dst.SetGeoTransform(data.GetGeoTransform())
    dst.SetProjection(data.GetProjection())
    out_band = dst.GetRasterBand(1)
    out_band.SetNoDataValue(0 if is_qa else ND)
    out_band.WriteArray(result)
    dst.FlushCache()
    dst = None
    return item["id"], key, {"href":name}, {"href": href, "band": band}


def main():
    root = pathlib.Path(sys.argv[1]).resolve()
    root.mkdir(parents=True, exist_ok=False)
    if len(sys.argv) > 2:
        lookup = {i["id"]:i for i in json.loads(pathlib.Path(sys.argv[2]).read_text())["features"]}
        scenes = [lookup[i] for i in IDS]
    else:
        scenes = [fetch(item_id) for item_id in IDS]
    with ThreadPoolExecutor(max_workers=6) as pool:
        results = list(pool.map(extract, [(root,i,b) for i in scenes for b in F]))
    mapping = {"red":"B04","nir":"B08","scl":"SCL"}
    items = []
    source = {}
    for item in scenes:
        _id = item["id"]
        source[_id] = {key:details for src,key,_,details in results if src == _id}
        items.append({
            "type":"Feature", "stac_version":"1.0.0", "id":_id, "bbox":item["bbox"],
            "geometry":item["geometry"], "properties":{"datetime":item["properties"]["datetime"]},
            "links":[{"rel":"derived_from","href":BASE+_id}],
            "assets": {mapping[key]:local for src,key,local,_ in results if src == _id}
        })
    (root/"items.json").write_text(json.dumps({"type":"FeatureCollection","features":items}, indent=2))
    (root/"acquisition.json").write_text(json.dumps({"public_items":source,"bounds_epsg32610":BOUNDS,
        "spectral_values":"reflectance = DN * source scale + source offset; mask raw nodata first",
        "scl_resampling":"nearest"}, indent=2))
    print("Extracted 9 windows, 64x64; pinned:", ", ".join(IDS))


if __name__ == "__main__":
    main()
