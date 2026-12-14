"""Independent optional integration check. Run from package root after cargo build."""
import json
from pathlib import Path
import subprocess
import tempfile
import sys
from osgeo import gdal

gdal.UseExceptions()
command = sys.argv[1] if len(sys.argv) > 1 else "target/debug/geo-classify"
with tempfile.TemporaryDirectory(dir=".") as tmp:
    src = "fixtures/two-band.tif"
    dst = str(Path(tmp) / "result.tif")
    stdout = subprocess.check_output([command, src, dst, "--k", "3", "--merge", "3:2"])
    report = json.loads(stdout)
    assert json.loads(Path(dst+".json").read_text()) == report
    a, b = gdal.Open(src), gdal.Open(dst)
    assert a.GetSpatialRef().IsSame(b.GetSpatialRef()) == 1
    assert a.GetGeoTransform() == b.GetGeoTransform()
    assert b.RasterCount == 1 and b.GetRasterBand(1).DataType == gdal.GDT_UInt16
    assert b.GetRasterBand(1).GetNoDataValue() == 0
    assert b.ReadAsArray().tolist() == [[0,1,1,1],[2,2,2,2],[2,0,2,0]]
    assert report["pixel_counts"] == [3,6,0]
    a, b = None, None
    print("PASS: CRS, affine, UInt16, NoData, labels, stdout/JSON and merged counts.")
