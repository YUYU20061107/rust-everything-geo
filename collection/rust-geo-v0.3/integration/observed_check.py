"""Independent CLI smoke check with an adversarial 3-scene, 4-pixel fixture."""
import json
import pathlib
import struct
import subprocess
import sys
import tempfile

from osgeo import gdal, osr

gdal.UseExceptions()
cli = pathlib.Path(sys.argv[1]).resolve()
crs = osr.SpatialReference()
crs.ImportFromEPSG(4326)
affine = (113.0, 0.01, 0.0, 23.0, 0.0, -0.01)
nd = -9999.0


with tempfile.TemporaryDirectory() as tmp:
    root = pathlib.Path(tmp)

    def raster(name, values):
        ds = gdal.GetDriverByName("GTiff").Create(str(root / name), 4, 1, 1, gdal.GDT_Float64)
        ds.SetGeoTransform(affine)
        ds.SetProjection(crs.ExportToWkt())
        band = ds.GetRasterBand(1)
        band.SetNoDataValue(nd)
        band.WriteRaster(0, 0, 4, 1, struct.pack("=4d", *values), buf_type=gdal.GDT_Float64)
        return {"href": name}

    f = []
    for i, (a, b, q) in enumerate([
        ([1, 8, 10, 1], [10, nd, 10, 10], [4, 4, 9, 4]),
        ([2, 7, 20, 3], [30, 70, 20, 20], [4, 4, 9, 4]),
        ([3, 6, 30, 9], [20, 60, 30, 90], [4, 9, 9, 9]),
    ], start=1):
        f.append({"type": "Feature", "id": f"s{i}", "stac_version": "1.0.0",
                  "bbox": [113.0,22.99,113.04,23.0],
                  "properties": {"datetime": f"2025-01-0{i}T00:00:00Z"},
                  "assets": {k:raster(f"{i}-{k}.tif",v) for k,v in [("B04",a),("B08",b),("SCL",q)]}})
    catalog = root / "items.json"
    catalog.write_text(json.dumps({"type":"FeatureCollection","features":f}))
    args = ["--start", "2025-01-01", "--end", "2025-02-01", "--bbox", "113,22,114,23"]

    def bands(name):
        ds = gdal.Open(str(root / name))
        assert ds.GetGeoTransform() == affine
        assert ds.GetSpatialRef().GetAuthorityCode(None) == "4326"
        return [struct.unpack("=4d", ds.GetRasterBand(i+1).ReadRaster(buf_type=gdal.GDT_Float64)) for i in range(ds.RasterCount)]

    def run(name, *options):
        subprocess.run([str(cli), str(catalog), str(root / name), *args, *options], check=True)

    run("old-red.tif", "--band", "B04")
    run("old-nir.tif", "--band", "B08")
    old = (bands("old-red.tif")[0][0], bands("old-nir.tif")[0][0])
    assert old == (2,20) and old not in [(1,10),(2,30),(3,20)], old
    if "--baseline-only" not in sys.argv:
        run("paired.tif", "--band", "B04", "--paired-band", "B08")
        paired = bands("paired.tif")
        assert [(paired[0][i],paired[1][i]) for i in (0,1,3)] == [(3,20),(7,70),(1,10)], paired
        ds = gdal.Open(str(root / "paired.tif"))
        for i in range(2):
            nodata = ds.GetRasterBand(i+1).GetNoDataValue()
            assert paired[i][2] == nodata, (paired[i][2],nodata)
        assert bands("paired.tif.provenance.tif") == [(3,2,0,1), (3,1,0,2)]
        report = json.loads((root / "paired.tif.json").read_text())
        assert [(i["scene_index"], i["id"]) for i in report["items"]] == [(1,"s1"),(2,"s2"),(3,"s3")]
        assert report["provenance"]["bands"] == ["scene_index","shared_count"]
        print("PASS: invented independent median vs observed spectra, shared QA, source index, counts, tie, CRS")
        if len(sys.argv) > 2:
            classify = pathlib.Path(sys.argv[2]).resolve()
            subprocess.run([str(classify), str(root/"paired.tif"), str(root/"classes.tif"), "--k", "2"], check=True)
            labels = bands("classes.tif")[0]
            assert labels[2] == 0 and labels[0] == labels[3] and labels[0] != labels[1], labels
            assert sorted(json.loads((root/"classes.tif.json").read_text())["pixel_counts"]) == [1,2]
            print("PASS: direct paired spectrum GeoTIFF -> K-means preserves mask and audit counts")

    else:
        print(f"CONFIRMED: independent per-band medians fabricate the pair {old}")
