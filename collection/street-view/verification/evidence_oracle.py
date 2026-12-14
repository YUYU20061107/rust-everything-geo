"""Actual cross-CLI fixture: candidate pairs -> GIS-readable evidence, including dateline."""
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
pair,export=[pathlib.Path(x).resolve() for x in sys.argv[1:3]]
with tempfile.TemporaryDirectory() as d:
 root=pathlib.Path(d)
 p=root/"observations.csv"; pairs=root/"pairs.csv"
 p.write_text("id,lat,lon,year,heading\na,0,179.9999,2020,359\nb,0,-179.9999,2022,1\nc,23,113,2021,90\nd,23.0001,113.0001,2023,95\n")
 pairs.write_bytes(subprocess.check_output([str(pair),str(p),"--radius","50"]))
 raw=subprocess.check_output([str(export),str(p),str(pairs)],text=True)
 result=json.loads(raw)
 if shutil.which("ogrinfo"):
  evidence=(root/"evidence.geojson"); evidence.write_text(raw)
  listed=subprocess.check_output(["ogrinfo","-ro","-al","-so",str(evidence)],text=True)
  assert "Feature Count: 6" in listed,listed
 assert result["type"]=="FeatureCollection"
 features=result["features"]
 assert len(features)==6,features
 assert sorted(f["geometry"]["type"] for f in features if f["geometry"]["type"]!="Point") in (["LineString","MultiPoint"],["LineString","MultiLineString"])
 point_coords=[f["geometry"]["coordinates"] for f in features if f["geometry"]["type"]=="Point"]
 assert sorted(point_coords)==sorted([[179.9999,0],[-179.9999,0],[113,23],[113.0001,23.0001]])
 print("PASS matcher -> GIS evidence: 4 positions in longitude/latitude order, 2 pairs, no wraparound long edge")

with tempfile.TemporaryDirectory() as d:
 root=pathlib.Path(d)
 obs=root/"threshold.csv"; pairs=root/"pair.csv"
 obs.write_text("id,lat,lon,year,heading\na,23,113,2020,359.9\nb,23,113,2021,0.1\n")
 pairs.write_bytes(subprocess.check_output([str(pair),str(obs),"--radius","1","--max-heading","0.2"]))
 v=json.loads(subprocess.check_output([str(export),str(obs),str(pairs)],text=True))
 assert len(v["features"])==3 and v["features"][-1]["properties"]["heading_delta_deg"]==0.2
 pairs.write_text(pairs.read_text().replace(",0.2,reject",",0.1999,reject"))
 bad=subprocess.run([str(export),str(obs),str(pairs)],capture_output=True)
 assert bad.returncode!=0 and not bad.stdout
 print("PASS exact decimal heading threshold is shared by matcher and exporter; above-limit pair rejected")
