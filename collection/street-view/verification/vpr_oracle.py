"""Check exact VPR metrics against a simple precomputed edge case."""
import json
import math
import pathlib
import subprocess
import sys
import tempfile
exe=pathlib.Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as d:
 p=pathlib.Path(d)
 g=p/"truth.csv"; r=p/"ranking.csv"
 g.write_text("query_id,candidate_id,relevance\na,one,1\na,two,1\nb,three,1\nc,four,1\nd,five,0\n")
 r.write_text("query_id,candidate_id,rank\na,noise,1\na,two,2\nb,three,1\nd,five,1\noutside,unknown,1\n")
 v=json.loads(subprocess.check_output([str(exe),str(g),str(r),"--k","1,2,10"],text=True))
 for k,rate in {"1":1/3,"2":2/3,"10":2/3}.items():
  assert math.isclose(v["recall_at_k"][k],rate,rel_tol=1e-8),v
 assert math.isclose(v["mrr"],.5,rel_tol=1e-8)
 assert math.isclose(v["query_coverage"],2/3,rel_tol=1e-8)
 print("PASS recall@1=1/3, recall@2=2/3, MRR=1/2, scored query coverage=2/3")
