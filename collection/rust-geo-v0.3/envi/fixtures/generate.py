"""Optional fixture regeneration: /usr/bin/python3 fixtures/generate.py (GDAL + NumPy)."""
from osgeo import gdal, osr
from pathlib import Path
import numpy as np

gdal.UseExceptions()
s = osr.SpatialReference()
s.ImportFromEPSG(4326)
folder = Path(__file__).resolve().parent

def make(name, bands):
    ds = gdal.GetDriverByName("GTiff").Create(str(folder / name), 4, 3, len(bands), gdal.GDT_Float32)
    ds.SetProjection(s.ExportToWkt())
    ds.SetGeoTransform((113.25, 0.001, 0.0001, 23.1, -0.0001, -0.001))
    for i, data in enumerate(bands, 1):
        b = ds.GetRasterBand(i)
        b.SetNoDataValue(-9999)
        b.WriteArray(np.array(data, dtype=np.float32).reshape((3, 4)))
    ds = None

# Two classes have identical first-band values. A classifier ignoring band 2 fails.
make("two-band.tif", [[-9999, 1, 1, 1, 1, 1, 100, 100, 100, 1, 1, np.nan],
                      [1, 1, 2, 3, 50, 51, 100, 101, 102, -9999, 52, 1]])
make("one-band.tif", [[-9999, 1, 1, 1, 1, 1, 100, 100, 100, 1, 1, np.nan]])
make("all-nodata.tif", [[-9999]*12])
gdal.SetConfigOption("GDAL_TIFF_INTERNAL_MASK", "YES")
make("masked.tif", [[-9999, 2, 90, 4, 4, 4, 4, 4, 4, 4, 4, 4]])
ds = gdal.Open(str(folder / "masked.tif"), gdal.GA_Update)
ds.CreateMaskBand(gdal.GMF_PER_DATASET)
mask = np.full((3,4), 255, dtype=np.uint8)
mask[0,2] = 0
ds.GetRasterBand(1).GetMaskBand().WriteArray(mask)
ds = None

# Raw grouping follows the first band; after calibration, the second dominates.
# The final row fails validity independently: two raw NoData, NaN, explicit mask.
make("scaled.tif", [[0,0,100,100]*2 + [-9999,0,np.nan,3],
                    [0,10,0,10]*2 + [0,-9999,0,3]])
ds = gdal.Open(str(folder / "scaled.tif"), gdal.GA_Update)
ds.GetRasterBand(1).SetScale(0.01)
ds.GetRasterBand(1).SetOffset(-1)
ds.GetRasterBand(2).SetOffset(10)
ds.CreateMaskBand(gdal.GMF_PER_DATASET)
mask = np.full((3,4), 255, dtype=np.uint8)
mask[2,3] = 0
ds.GetRasterBand(1).GetMaskBand().WriteArray(mask)
ds = None
