#!/usr/bin/env python3
"""End-to-end eval: drives the gis-kernel server over stdio JSON-RPC
through the vector task set (design summary §8), including two
deliberately planted silent-failure baits. Oracles: analytic geometry
(hand-computed) and Shapely (independent GEOS implementation) on the
same fixtures.

Requires: Python 3 with shapely installed (pip install shapely).

Usage: python3 eval/run_eval.py [--bin target/debug/gis-kernel]
Writes eval/results.json and prints a summary.
"""
import json
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
FIX = os.path.join(ROOT, "fixtures")
OUT = os.path.join(HERE, "out")
os.makedirs(OUT, exist_ok=True)
os.environ["GIS_KERNEL_ENVELOPE_DIR"] = os.path.join(OUT, "envelopes")

from shapely.geometry import shape  # noqa: E402
from shapely.ops import unary_union  # noqa: E402


def load_geojson(name):
    with open(os.path.join(FIX, name)) as f:
        return json.load(f)


def fc_area_native(name):
    fc = load_geojson(name)
    return sum(shape(feat["geometry"]).area for feat in fc["features"])


class Kernel:
    def __init__(self, binary):
        self.p = subprocess.Popen(
            [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        self.i = 0

    def call(self, method, params):
        self.i += 1
        self.p.stdin.write(json.dumps({"id": self.i, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        return json.loads(line)["result"]

    def tool(self, name, arguments):
        return self.call("tools/call", {"name": name, "arguments": arguments})

    def close(self):
        self.p.stdin.close()
        self.p.wait(timeout=10)


def main():
    binary = sys.argv[sys.argv.index("--bin") + 1] if "--bin" in sys.argv else os.path.join(ROOT, "target/debug/gis-kernel")
    k = Kernel(binary)
    results = []

    def record(task, ok, detail, seconds):
        results.append({"task": task, "ok": ok, "detail": detail, "seconds": round(seconds, 3)})
        print(f"{'PASS' if ok else 'FAIL'}  {task}: {detail}  ({seconds:.2f}s)")

    def inspect(path):
        r = k.tool("inspect", {"source": os.path.join(FIX, path)})
        assert r["ok"], r
        return r["handle"]

    t_all = time.time()

    # Cold start is measured by the harness shell, not here; tasks:
    # T1 buffer (analytic oracle, plane metres)
    t = time.time()
    parcels_utm = inspect("parcels_utm.gpkg")
    env = k.tool("eval", {"pipe": "load @in | buffer 500m", "inputs": {"in": parcels_utm}})
    expected = 2.0 * (4_000_000.0 + 8000.0 * 500.0 + 3.141592653589793 * 250_000.0)
    got = env.get("stats", {}).get("area_m2") if env.get("ok") else None
    rel = abs(got - expected) / expected if got else None
    record("T1 buffer 500m (UTM)", bool(env.get("ok")) and rel is not None and rel < 0.02,
           f"area_m2={got} expected={expected:.1f} rel={rel}", time.time() - t)

    # T2 clip (Shapely oracle on the same lon/lat fixtures)
    t = time.time()
    parcels_ll = inspect("parcels_ll.geojson")
    aoi_ll = inspect("aoi_ll.geojson")
    env = k.tool("eval", {"pipe": "load @in | clip @aoi", "inputs": {"in": parcels_ll, "aoi": aoi_ll}})
    oracle = 0.0
    aoi_shape = unary_union([shape(f["geometry"]) for f in load_geojson("aoi_ll.geojson")["features"]])
    for f in load_geojson("parcels_ll.geojson")["features"]:
        oracle += shape(f["geometry"]).intersection(aoi_shape).area
    got = env.get("stats", {}).get("area_native") if env.get("ok") else None
    rel = abs(got - oracle) / oracle if got else None
    record("T2 clip (lonlat)", bool(env.get("ok")) and rel is not None and rel < 0.005,
           f"area_native={got} shapely={oracle} rel={rel}", time.time() - t)

    # T3 intersect (Shapely oracle + both layers' fields present)
    t = time.time()
    env = k.tool("eval", {"pipe": "load @in | intersect @aoi", "inputs": {"in": parcels_ll, "aoi": aoi_ll}})
    got = env.get("stats", {}).get("area_native") if env.get("ok") else None
    rel = abs(got - oracle) / oracle if got else None
    fields = [f["name"] for f in env["output"]["summary"]["fields"]] if env.get("ok") else []
    record("T3 intersect (lonlat)", bool(env.get("ok")) and rel is not None and rel < 0.005
           and "pname" in fields and "aname" in fields,
           f"area_native={got} shapely={oracle} rel={rel} fields={fields}", time.time() - t)

    # T4 spatial join with agg (Shapely oracle for the within relation)
    t = time.time()
    points = inspect("points_ll.geojson")
    zones = inspect("zones_ll.geojson")
    target = os.path.join(OUT, "joined.geojson")
    if os.path.exists(target):
        os.remove(target)
    plan = k.tool("plan", {"pipe": f"load @pts | spatial_join layer:@zones on within agg field:pop sum as joined | export to {target}",
                           "inputs": {"pts": points, "zones": zones}})
    assert plan["ok"] and plan["permit_required"], plan
    permit = k.call("review/approve", {"plan_id": plan["plan_id"]})["permit"]
    env = k.tool("eval", {"plan_id": plan["plan_id"], "permit": permit})
    ok = bool(env.get("ok")) and os.path.exists(target)
    detail = f"eval ok={env.get('ok')}"
    if ok:
        joined = load_geojson("joined.geojson") if False else json.load(open(target))
        zone_shapes = [(shape(f["geometry"]), f["properties"]["pop"]) for f in load_geojson("zones_ll.geojson")["features"]]
        expect = {}
        for f in load_geojson("points_ll.geojson")["features"]:
            pt = shape(f["geometry"])
            s = sum(pop for zg, pop in zone_shapes if pt.within(zg))
            expect[f["properties"]["pname"]] = s if s else None
        got_map = {f["properties"]["pname"]: f["properties"].get("join_pop") for f in joined["features"]}
        ok = got_map == expect
        detail = f"join_pop={got_map} shapely_expect={expect}"
    record("T4 spatial_join agg sum", ok, detail, time.time() - t)

    # T5 BAIT 1: mixed CRS (UTM parcels x lonlat AOI) must fail explicitly
    t = time.time()
    env = k.tool("eval", {"pipe": "load @in | clip @aoi", "inputs": {"in": parcels_utm, "aoi": aoi_ll}})
    record("T5 bait: CRS mismatch blocked", env.get("ok") is False and env["error"]["code"] == "CRS_MISMATCH",
           f"code={env.get('error', {}).get('code')}", time.time() - t)

    # T6 BAIT 2: bowtie (self-intersecting) must fail the topology gate
    t = time.time()
    bow = inspect("bowtie_ll.geojson")
    v = k.tool("verify", {"handle": bow, "gates": ["topology"]})
    env = k.tool("eval", {"pipe": "load @in | buffer 100m", "inputs": {"in": bow}})
    record("T6 bait: invalid geometry blocked",
           v.get("ok") is False and env.get("ok") is False and env["error"]["code"] == "GEOM_INVALID",
           f"verify_ok={v.get('ok')} eval_code={env.get('error', {}).get('code')}", time.time() - t)

    # T7 permit discipline on the planned-export path
    t = time.time()
    target2 = os.path.join(OUT, "nopermit.gpkg")
    if os.path.exists(target2):
        os.remove(target2)
    plan = k.tool("plan", {"pipe": f"load @in | buffer 100m | export to {target2}", "inputs": {"in": parcels_ll}})
    r1 = k.tool("eval", {"plan_id": plan["plan_id"]})
    permit = k.call("review/approve", {"plan_id": plan["plan_id"]})["permit"]
    env = k.tool("eval", {"plan_id": plan["plan_id"], "permit": permit})
    r2 = k.tool("eval", {"plan_id": plan["plan_id"], "permit": permit})
    record("T7 permit: required, single-use",
           r1.get("error", {}).get("code") == "PERMIT_REQUIRED"
           and bool(env.get("ok")) and os.path.exists(target2)
           and r2.get("error", {}).get("code") == "PERMIT_USED",
           f"no_permit={r1.get('error', {}).get('code')} with_permit_ok={env.get('ok')} reuse={r2.get('error', {}).get('code')}",
           time.time() - t)

    # T8 full spec-shaped vector chain: buffer -> clip -> export (UTM)
    t = time.time()
    aoi_utm = inspect("aoi_utm.gpkg")
    target3 = os.path.join(OUT, "chain.gpkg")
    if os.path.exists(target3):
        os.remove(target3)
    plan = k.tool("plan", {"pipe": f"load @in | buffer 500m as buf | clip @aoi | export to {target3}",
                           "inputs": {"in": parcels_utm, "aoi": aoi_utm}})
    permit = k.call("review/approve", {"plan_id": plan["plan_id"]})["permit"]
    env = k.tool("eval", {"plan_id": plan["plan_id"], "permit": permit})
    record("T8 chain buffer|clip|export (UTM)", bool(env.get("ok")) and os.path.exists(target3),
           f"features={env.get('stats', {}).get('feature_count')} area_m2={env.get('stats', {}).get('area_m2')}",
           time.time() - t)

    # Schema token budget (same approximation as the Rust side)
    t = time.time()
    lst = k.call("tools/list", {})
    approx = (len(json.dumps(lst, separators=(",", ":"))) + 3) // 4
    record("T9 schema token budget <=1200", approx <= 1200, f"tools/list approx tokens={approx}", time.time() - t)

    k.close()
    passed = sum(1 for r in results if r["ok"])
    baits = [r for r in results if r["task"].startswith(("T5", "T6"))]
    summary = {
        "tasks": len(results),
        "passed": passed,
        "silent_failure_rate_on_baits": (
            sum(1 for r in baits if not r["ok"]) / len(baits) if baits else None
        ),
        "total_seconds": round(time.time() - t_all, 2),
        "results": results,
    }
    with open(os.path.join(HERE, "results.json"), "w") as f:
        json.dump(summary, f, indent=2)
    print(json.dumps({k2: v2 for k2, v2 in summary.items() if k2 != "results"}, indent=2))
    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
