"""Independent synthetic black-box gates. Run: python3 reviewer_blackbox.py BIN_DIR
BIN_DIR must contain the five compiled geo-* executables. No network or external packages.
"""
import tempfile
if not __debug__:
    raise SystemExit("Assertions are required; do not run with -O")
import csv, json, subprocess as sp, pathlib as pl, math, io, sys
if len(sys.argv)!=2:
    raise SystemExit("usage: python3 reviewer_blackbox.py BIN_DIR")
bin_dir=pl.Path(sys.argv[1]).resolve()
tmp=tempfile.TemporaryDirectory()
P=pl.Path(tmp.name)
cmd={k:bin_dir/n for k,n in zip(('pair','locqc','split','vpr','evidence'),('geo-pair','geo-loc-qc','geo-split-audit','geo-vpr-score','geo-evidence'))}
count=0
def test(tool,*args,rc=0):
 global count
 proc=sp.run([cmd[tool],*args],capture_output=True,text=True)
 assert proc.returncode==rc,(tool,args,proc.returncode,rc,proc.stderr,proc.stdout[:200])
 if rc==2: assert proc.stderr and not proc.stdout
 count+=1
 if rc==2 or tool=='pair': return proc.stdout
 return json.loads(proc.stdout)
def save(name,s):
 path=P/(name+'.csv');path.write_text(s);return path
views=save('views','id,lat,lon,year,heading\nA,0,179.99995,2020,359\nB,0,-179.99995,2021,1\nC,23,113,2021,3\nD,23,113.0001,2023,5\nE,23,113,2023,\n')
args=['--radius','15','--max-heading','4']
s=test('pair',views,*args)
rows=list(csv.DictReader(io.StringIO(s)))
assert [(r['id_a'],r['id_b'],float(r['heading_delta_deg'])) for r in rows]==[('A','B',2),('C','D',2)]
for r,lat in zip(rows,[0,23]):
 assert math.isclose(float(r['distance_m']),math.radians(.0001)*6371008.8*math.cos(math.radians(lat)),abs_tol=1e-6)
geo=test('evidence',views,save('pairs',s))
f=geo['features']
assert len(f)==7 and f[2]['geometry']['coordinates']==[113,23] and f[4]['properties']['heading']==None
assert f[5]['geometry']==dict(type='MultiPoint',coordinates=[[179.99995,0],[-179.99995,0]]) and f[6]['geometry']==dict(type='LineString',coordinates=[[113,23],[113.0001,23]])
s2=test('pair',views,*args,'--missing-heading','allow')
features=test('evidence',views,save('relaxed',s2))['features']
assert len(features)==8 and features[-1]['properties']['display']=='coincident'
test('evidence',views,save('foreign',s.replace('C,D,','X,D,')),rc=2)
test('pair',save('badviews',views.read_text().replace('23,113,2023','91,113,2023')),*args,rc=2)
print('pair/evidence normal and malformed passed')
truth=save('t','query_id,candidate_id,relevance\nx,a,1\nx,b,1\ny,b,1\nz,c,0\n')
ranking=save('r','query_id,candidate_id,rank\nx,w,1\nx,v,2\nx,b,3\nx,a,4\nt,d,1\n')
v=test('vpr',truth,ranking,'--k','1,2,3')
assert v['evaluated_queries']==2 and v['unscored_queries']==2 and v['mrr']==1/6 and v['query_coverage']==.5 and v['recall_at_k']=={'1':0,'2':0,'3':.5}
test('vpr',truth,ranking,'--require-judged',rc=2)
test('vpr',truth,save('r2',ranking.read_text().replace('a,4','a,5')),rc=2)
assert test('vpr',save('no_q','query_id,candidate_id,relevance\n'),ranking)['mrr']==None
print('VPR passed')
g=save('groups','id,split,lat,lon,route\na,train,20,130,A\nb,test,20,130,A\nc,train,20,130,\nd,test,0,0,A\ne,test,20,139,\n')
rep=test('split',g,'--radius-m','0','--max-findings','1',rc=1)
assert [rep[k] for k in ('cross_split_pairs','near_pairs','same_group_pairs','both_pairs','flagged_pairs','findings_returned','findings_truncated')]==[6,2,2,1,3,1,True],rep
test('split',save('g2',g.read_text().replace('20,139',',139')),'--radius-m','0',rc=2)
assert test('split',save('g3','id,split,lat,lon\na,X,0,1\nb,Y,0,0\n'),'--radius-m','0')['status']=='clean'
print('split passed')
header='id,role,ref_x,ref_y,ref_z,est_x,est_y,est_z\nc,control,0,0,0,1000,1000,1000\n'
pts=save('p',header+''.join(f'p{i},check,{i},0,0,{2*i},0,-2\n' for i in range(1,21)))
a=['--frame','LOCAL_SIMPLE','--units','m','--max-h-p95','19','--max-v-p95','2','--min-check','20']
q=test('locqc',pts,*a)
m=q['metrics']
assert q['denominator']==20 and m['horizontal_m']['p95']==19 and m['vertical_bias_m']==-2 and m['vertical_abs_m']['p95']==2 and math.isclose(m['horizontal_m']['rmse'],math.sqrt(143.5))
assert test('locqc',save('controls',header),*a,rc=1)['metrics']==None
test('locqc',pts,*['deg' if x=='m' else x for x in a],rc=2)
test('locqc',pts,*['18.99' if x=='19' else x for x in a],rc=1)
print('locqc passed',count)
for d,args in [('locqc',a),('vpr',[ranking]),('pair',['--radius','1']),('split',['--radius-m','1']),('evidence',[P/'pairs.csv'])]:
 test(d,P/'no-this-file.csv',*args,rc=2)
print('unavailable input file passed',count)
vv=save('headfix','id,lat,lon,year,heading\na,0,0,2020,359.9\nb,0,0,2021,0.1\n')
t=test('pair',vv,'--radius','1','--max-heading','0.2')
assert len(test('evidence',vv,save('headpair',t))['features'])==3
print('boundary passed',count)
positions=[(lat,lon) for lat in (-90,-89.99999,-37.4,0,37.4,89.99999,90) for lon in (-180,-179.99999,0,179.99999,180)]
n=len(positions)
obs=save('worlds','id,lat,lon,year\n'+''.join(f'w{i},{x},{y},{1990+i}\n' for i,(x,y) in enumerate(positions)))
allpairs=test('pair',obs,'--radius','21000000')
features=test('evidence',obs,save('worldpair',allpairs))['features']
assert len(features)==n+n*(n-1)//2
for f in features[n:]:
 p=f['properties']; a=int(p['id_a'][1:]); b=int(p['id_b'][1:]); assert a<b
 (u,v),(w,x)=positions[a],positions[b]
 assert f['geometry']['coordinates']==[[v,u],[x,w]]
 if abs(v-x)>=180 or abs(u)==90 or abs(w)==90: assert f['geometry']['type']=='MultiPoint'
print('Global axes and antipode screen:',n,len(features)-n)

print("PASS:",count,"independent CLI invocations")
tmp.cleanup()
