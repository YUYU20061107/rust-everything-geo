"""Check pixel-level results against independently calculated fixture values."""
import json
import pathlib
import struct
import sys

from osgeo import gdal, osr

gdal.UseExceptions()
root = pathlib.Path(sys.argv[1])


def read(name, nodata):
    ds = gdal.Open(str(root / name))
    b = ds.GetRasterBand(1)
    assert (ds.RasterXSize, ds.RasterYSize) == (4, 2)
    assert ds.GetGeoTransform() == (113, 0.01, 0, 23, 0, -0.01)
    dst = osr.SpatialReference()
    dst.ImportFromEPSG(4326)
    assert ds.GetSpatialRef().GetAuthorityCode(None) == dst.GetAuthorityCode(None)
    assert b.GetNoDataValue() == nodata
    return struct.unpack("=8f", b.ReadRaster(buf_type=gdal.GDT_Float32))


assert read("red.tif", -9999) == (2, 3, 26, 27, 2, 3, 26, -9999)
assert read("nir.tif", -9999) == (3, 4, 51, 52, 3, 4, 51, -9999)
labels = read("classes.tif", 0)
low, high = labels[0], labels[2]
assert low != high and low > 0 and high > 0
assert labels == (low, low, high, high, low, low, high, 0)
report = json.loads((root / "classes.tif.json").read_text())
assert report["valid_pixels"] == 7 and report["nodata_pixels"] == 1
assert sorted(report["pixel_counts"]) == [3, 4]
print("PASS: STAC -> masked medians -> multiband GeoTIFF -> K-means (pixels, mask, CRS, counts)")
