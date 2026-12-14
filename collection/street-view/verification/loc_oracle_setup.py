"""Independent loc-qc fixture: check distances 5, 13 and 0; control outlier excluded."""
import csv
from pathlib import Path
import sys
out=Path(sys.argv[1])
with out.open("w",newline="") as f:
    w=csv.writer(f)
    w.writerow("id,role,ref_x,ref_y,ref_z,est_x,est_y,est_z".split(","))
    w.writerows([
        ["bad-control","control",0,0,0,1000,0,1000],
        ["h5","check",10,10,10,13,14,8],
        ["h13","check",-10,0,10,-5,12,4],
        ["origin","check",1,1,5,1,1,5],
    ])
if len(sys.argv)>2:
    import json, math, subprocess
    b=str(Path(sys.argv[2]).resolve())
    args=[b,str(out),"--frame","LOCAL_QC","--units","m","--max-h-p95","13","--max-v-p95","6","--min-check","3"]
    good=subprocess.run(args,capture_output=True,text=True)
    assert good.returncode==0,good
    v=json.loads(good.stdout); m=v["metrics"]
    assert v["counts"]=={"total":4,"control":1,"check":3} and m["p95_rank"]==3
    assert m["horizontal_m"]["p95"]==13 and m["vertical_abs_m"]["p95"]==6
    assert math.isclose(m["horizontal_m"]["rmse"],math.sqrt(194/3),rel_tol=1e-12)
    assert math.isclose(m["vertical_bias_m"],-8/3,rel_tol=1e-12)
    args[args.index("--max-h-p95")+1]="12"
    bad=subprocess.run(args,capture_output=True,text=True)
    assert bad.returncode==1 and "HORIZONTAL_P95_EXCEEDED" in json.loads(bad.stdout)["gate"]["reasons"]
    print("PASS withheld points only, exact p95, residual sign and gate equality/failure")
