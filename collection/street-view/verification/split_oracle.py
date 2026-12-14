"""Independent known cross-split positives: longitude wrapping and disjoint route leakage."""
import json
import pathlib
import subprocess
import sys
import tempfile
exe=pathlib.Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as d:
 p=pathlib.Path(d)/"split.csv"
 p.write_text("id,split,lat,lon,group\na,train,0,179.9999,r1\nb,check,0,-179.9999,r2\nc,check,10,10,r1\nd,train,10,10.1,\n")
 r=subprocess.run([str(exe),str(p),"--radius-m","30"],capture_output=True,text=True)
 assert r.returncode==1,r
 v=json.loads(r.stdout)
 assert v["near_pairs"]==1 and v["same_group_pairs"]==1 and v["flagged_pairs"]==2 and v["missing_group_rows"]==1,v
 want={frozenset(("a","b")):(True,False),frozenset(("a","c")):(False,True)}
 got={frozenset((f["id_a"],f["id_b"])):(f["near"],f["same_group"]) for f in v["findings"]}
 assert got==want,v
 print("PASS antimeridian leakage, same-group far away leakage, counts and valid flagged exit")

import csv
import itertools
import math
import random
rng=random.Random(781)
rows=[]
for a,b in [(0,179.9994),(23,113),(-30,5),(89.999,-80)]:
 for i in range(23):
  lat=a+rng.uniform(-.0003,.0003)
  lon=((b+rng.uniform(-.001,.001)+180)%360)-180
  rows.append((f"im{len(rows):03}",rng.choice(["train","val","test"]),lat,lon,rng.choice(["","g1","g2","g3"])))
def dist(p,q):
 lat1,lon1,lat2,lon2=map(math.radians,(p[2],p[3],q[2],q[3]))
 u=[math.sin((lat2-lat1)/2)**2, math.cos(lat1)*math.cos(lat2)*math.sin((lon2-lon1)/2)**2]
 return 6371008.8*2*math.asin(math.sqrt(min(1,math.fsum(u))))
with tempfile.TemporaryDirectory() as d:
 p=pathlib.Path(d)/"random.csv"
 with p.open("w",newline="") as f:
  w=csv.writer(f);w.writerow(["id","split","lat","lon","group"]);w.writerows(rows)
 for rad in (0,10,35,200):
  cross=[(a,b) for a,b in itertools.combinations(rows,2) if a[1]!=b[1]]
  annotated=[(a,b,dist(a,b)<=rad,bool(a[4]) and a[4]==b[4]) for a,b in cross]
  positives=[x for x in annotated if x[2] or x[3]]
  got=subprocess.run([str(exe),str(p),"--radius-m",str(rad),"--max-findings","15"],capture_output=True,text=True)
  v=json.loads(got.stdout)
  assert v["cross_split_pairs"]==len(cross) and v["flagged_pairs"]==len(positives)
  assert v["near_pairs"]==sum(x[2] for x in annotated) and v["same_group_pairs"]==sum(x[3] for x in annotated)
  assert [(p["id_a"],p["id_b"]) for p in v["findings"]]==[(a[0],b[0]) for a,b,_,_ in positives[:15]]
 print("PASS 92 rows × four radii against brute-force split counts and capped lexicographic findings")
