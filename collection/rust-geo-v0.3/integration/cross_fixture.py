"""Generate tiny synthetic GeoTIFFs and STAC items for the cross-tool test."""
import json
import pathlib
import struct
import sys

from osgeo import gdal, osr

gdal.UseExceptions()
directory = pathlib.Path(sys.argv[1])
directory.mkdir(exist_ok=True, parents=True)
crs = osr.SpatialReference()
crs.ImportFromEPSG(4326)
transform = (113.0, 0.01, 0, 23.0, 0, -0.01)


def band(name, pixels, dtype=gdal.GDT_Float32):
    ds = gdal.GetDriverByName("GTiff").Create(str(directory / name), 4, 2, 1, dtype)
    ds.SetGeoTransform(transform)
    ds.SetProjection(crs.ExportToWkt())
    ds.GetRasterBand(1).WriteRaster(
        0, 0, 4, 2, struct.pack("=8f", *pixels), buf_type=gdal.GDT_Float32
    )
    ds = None
    return {"href": name, "type": "image/tiff; application=geotiff"}


features = []
for ix, shift in enumerate([0, 2], start=1):
    assets = {
        "B04": band(f"{ix}-red.tif", [v+shift for v in [1,2,25,26,1,2,25,26]]),
        "B08": band(f"{ix}-nir.tif", [v+shift for v in [2,3,50,51,2,3,50,51]]),
        "SCL": band(f"{ix}-qa.tif", [4,4,4,4,4,4,4,9], gdal.GDT_Byte),
    }
    features.append({
        "stac_version": "1.0.0", "type": "Feature", "id": f"day{ix}",
        "bbox": [113.0,22.98,113.04,23.0],
        "geometry": {"type": "Polygon", "coordinates": [[[113,22.98],[113.04,22.98],[113.04,23],[113,23],[113,22.98]]]},
        "properties": {"datetime": f"2025-01-0{ix}T00:00:00Z"},
        "assets": assets, "links": []
    })

(directory / "items.json").write_text(json.dumps({"type":"FeatureCollection","features":features}), encoding="utf-8")
