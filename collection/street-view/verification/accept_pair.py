"""Exercise released street-view candidate CLI against an independent all-pairs oracle."""
import csv
import io
import itertools
import math
from pathlib import Path
import random
import subprocess
import sys
import tempfile

cli=Path(sys.argv[1]).resolve()
rand=random.Random(4390)
data=[
    ("seam east",0.,179.9998,2021,359.),
    ("seam west",0.,-179.9998,2024,1.),
    ("pole north",89.9999,-130.,2022,None),
    ("pole south",89.9999,80.,2025,200.),
    ("same day a",23.,113.,2023,10.),("same day b",23.,113.,2023,10.),
    ('quote,"region"',23.0001,113.0001,2024,10.1),
]
for cx,cy in [(23.1,113.3),(-36.0,145.0),(70.1,-20.0),(0.0,-178.0)]:
    for i in range(29):
        data.append((f"p-{len(data)}",cx+rand.uniform(-.002,.002),cy+rand.uniform(-.004,.004),
                     rand.randint(2020,2025),rand.choice([None,359.8,1.0,31.,100.,rand.random()*360])))
rand.shuffle(data)

def unit(lat,lon):
    a,b=map(math.radians,(lat,lon))
    return (math.cos(a)*math.cos(b),math.cos(a)*math.sin(b),math.sin(a))
def distance(p,q):
    u,v=unit(*p[1:3]),unit(*q[1:3])
    cross=[u[(i+1)%3]*v[(i+2)%3]-u[(i+2)%3]*v[(i+1)%3] for i in range(3)]
    dot=math.fsum(a*b for a,b in zip(u,v))
    return 6371008.8*math.atan2(math.hypot(*cross),dot)
def oracle(rad,limit,allow):
    ret={}
    for p,q in itertools.combinations(data,2):
        if p[3]==q[3]: continue
        if p[3]>q[3]: p,q=q,p
        d=distance(p,q)
        if d>rad: continue
        hd=None if None in (p[4],q[4]) else min(abs(p[4]-q[4]),360-abs(p[4]-q[4]))
        if limit is not None and (hd is None and not allow or hd is not None and hd>limit): continue
        ret[p[0],q[0]]=(d,hd)
    return ret

with tempfile.TemporaryDirectory() as d:
    p=Path(d)/"input.csv"
    def write(rows):
        with p.open("w",newline="") as stream:
            w=csv.writer(stream); w.writerow(["id","lat","lon","year","heading"]); w.writerows(rows)
    for rad,limit,allow in [(55,None,True),(200,5,False),(200,5,True),(300,180,True)]:
        args=[str(cli),str(p),"--radius",str(rad)]
        if limit is not None: args+=["--max-heading",str(limit),"--missing-heading","allow" if allow else "reject"]
        write(data)
        out=subprocess.check_output(args,text=True)
        write(reversed(data))
        assert subprocess.check_output(args,text=True)==out, "input order changed deterministic output"
        got=list(csv.DictReader(io.StringIO(out)))
        expect=oracle(rad,limit,allow)
        keys=[(r["id_a"],r["id_b"]) for r in got]
        assert len(got)==len(set(keys)) and set(keys)==set(expect), (len(got),len(expect))
        for k,r in zip(keys,got):
            m,heading=expect[k]
            assert abs(float(r["distance_m"])-m)<.005, (k,r,m)
            if heading is None: assert r["heading_delta_deg"] in ("","null")
            else: assert abs(float(r["heading_delta_deg"])-heading)<.005
        print(f"PASS radius={rad}; heading={limit}; missing allow={allow}: {len(got)} pairs")
    for invalid in [[*data[:2],data[0]],[("x",90.01,113.,2024,0.)],[("x",20.,181.,2024,0.)]]:
        write(invalid)
        result=subprocess.run([str(cli),str(p),"--radius","55"],capture_output=True)
        assert result.returncode!=0 and not result.stdout
    print("PASS: antimeridian, polar neighborhood, heading wrap, CSV quoting, invalid rows and order invariance")
