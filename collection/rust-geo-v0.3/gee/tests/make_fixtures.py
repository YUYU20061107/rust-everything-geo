"""Create tiny synthetic co-registered scenes. Run with system Python + GDAL."""
from pathlib import Path
import json, struct
from osgeo import gdal,osr
gdal.UseExceptions()
root=Path(__file__).resolve().parents[1]/'fixtures'
root.mkdir(exist_ok=True)
srs=osr.SpatialReference()
srs.ImportFromEPSG(4326)
def write(name,values,dx=0.0):
    d=gdal.GetDriverByName('GTiff').Create(str(root/name),6,4,1,gdal.GDT_Int16)
    d.SetProjection(srs.ExportToWkt())
    d.SetGeoTransform([113.1+dx,.01,0,22.9,0,-.01])
    b=d.GetRasterBand(1)
    b.SetNoDataValue(-9999)
    b.WriteRaster(0,0,6,4,struct.pack('24h',*values))
    d=None
features=[]
for i,date in enumerate(['01-01','01-11','01-21','02-01','01-22']):
    x=114.1 if i==4 else 113.1
    bbox=[x,22.86,round(x+.06,2),22.9]
    a,b,c,d=bbox
    assets={}
    for key in ('B04','B08','SCL'):
        name=f's{i}_{key}.tif'
        assets[key]={'href':'./'+name,'type':'image/tiff; application=geotiff','roles':['data']}
        if key=='SCL':
            vals=[4,5,6]*8
            vals[0]=[3,8,9][i%3]
            if i==1:vals[1]=10
            if i!=0:vals[2]=11
        else:
            bases=[100,400,800] if key=='B04' else [900,600,200]
            vals=[bases[(j%6)//2]+10*i+j for j in range(24)]
            if i==2:vals[3]=-9999
        write(name,vals,1 if i==4 else 0)
        if i==0 and key=='SCL':write('shifted.tif',vals,.001)
    features.append(dict(type='Feature',stac_version='1.0.0',id=f's{i}',bbox=bbox,
      geometry=dict(type='Polygon',coordinates=[[[a,b],[c,b],[c,d],[a,d],[a,b]]]),
      properties={'datetime':f'2025-{date}T00:00:00Z'},links=[],assets=assets))
(root/'items.json').write_text(json.dumps(dict(type='FeatureCollection',features=features),indent=2)+'\n')
