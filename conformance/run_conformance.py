#!/usr/bin/env python3
"""CRS conformance set (design summary §5): terrio-crs vs PROJ (pyproj, primary
reference) with GDAL (via rasterio) as second reference.

For every EPSG code in the must-verify set, sample points inside the
code's area of use (lon/lat grid, inset), run forward (EPSG:4326 -> code)
and roundtrip (code -> EPSG:4326, compared against the original points)
through both terrio-crs (via the crsprobe binary) and pyproj. Errors are
folded to metres: directly for projected targets, via PROJ's Geod for
geographic targets.

Classification (design summary §5.1, per code):
  forward max err <= 0.01 m and roundtrip max err <= 0.001 m -> verified
  forward max err <= 1 m                                     -> declared
  otherwise / transform failures                             -> unverified

Outputs (this directory):
  results.json  - per-code rows (state, errors, oracle disagreement flag)
  summary.json  - counts + verified share + oracle versions
  crs_table.rs  - generated kernel table (written next to this script;
                  copy it over src/crs_table.rs)

Usage:
  python3 run_conformance.py --probe <path-to-crsprobe>   # needs pyproj + rasterio
"""
import argparse
import json
import math
import subprocess
import sys
from pathlib import Path

import pyproj
from pyproj import CRS, Transformer
from pyproj.database import query_crs_info
from pyproj.enums import PJType as ProjKind
from pyproj import Geod
import rasterio
from rasterio.warp import transform as gdal_transform

HERE = Path(__file__).resolve().parent
GEOD = Geod(ellps="WGS84")


def build_code_list():
    """The design summary §5.1 must-verify set, by category. CGCS2000 / Beijing 1954 /
    Xian 1980 projected codes are enumerated from the EPSG database itself
    (via pyproj) instead of being hand-listed."""
    codes = {}  # epsg -> (category, name)

    def add(code, category):
        if code not in codes:
            try:
                name = CRS.from_epsg(code).name
            except Exception:
                name = "?"
            codes[code] = (category, name)

    for c in (4326, 4490):
        add(c, "geographic")
    for c in (3857, 3395):
        add(c, "web-mercator/world-mercator")
    # UTM north: the China-span zones plus a spread of global ones; two
    # southern-hemisphere zones for symmetry.
    for c in list(range(32643, 32654)) + [32601, 32630, 32632, 32660, 32749, 32750]:
        add(c, "utm")

    infos = query_crs_info(auth_name="EPSG", pj_types=[ProjKind.PROJECTED_CRS])
    for info in infos:
        n = info.name
        if "CGCS2000" in n:
            add(int(info.code), "cgcs2000-gauss-kruger")
        elif "Beijing 1954" in n:
            add(int(info.code), "beijing1954-gauss-kruger")
        elif "Xian 1980" in n:
            add(int(info.code), "xian1980-gauss-kruger")
    return codes


def sample_points(crs):
    """Lon/lat sample points inside the CRS area of use (inset grid)."""
    aou = crs.area_of_use
    if aou is None:
        return None
    west, south, east, north = aou.west, aou.south, aou.east, aou.north
    if not all(math.isfinite(v) for v in (west, south, east, north)):
        return None
    if east - west > 180 or north - south > 90:
        # Antimeridian-spanning / near-global areas: clamp to a sane window
        # around the area centre so samples stay in the valid region.
        cx, cy = (west + east) / 2.0, (south + north) / 2.0
        west, east = cx - 30.0, cx + 30.0
        south, north = max(-80.0, cy - 20.0), min(84.0, cy + 20.0)
    pts = []
    for i in range(5):
        for j in range(5):
            fx = 0.12 + 0.19 * i
            fy = 0.12 + 0.19 * j
            pts.append((west + fx * (east - west), south + fy * (north - south)))
    return pts


def dist_m(a, b, dst_is_geographic):
    """Distance in metres between two (x, y) results."""
    if dst_is_geographic:
        _, _, d = GEOD.inv(a[0], a[1], b[0], b[1])
        return d
    return math.hypot(a[0] - b[0], a[1] - b[1])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--probe", required=True, help="path to the crsprobe binary")
    args = ap.parse_args()

    codes = build_code_list()
    print(f"must-verify set: {len(codes)} codes")

    jobs = []
    meta = {}
    for code, (category, name) in sorted(codes.items()):
        crs = CRS.from_epsg(code)
        pts = sample_points(crs)
        meta[code] = {"category": category, "name": name, "points": pts}
        if pts is None:
            continue
        if code != 4326:
            jobs.append({"src": 4326, "dst": code,
                         "points": [[x, y] for x, y in pts]})
    # Roundtrip jobs need the forward terrio results; run in a second pass.

    def run_probe(job_list):
        payload = json.dumps({"jobs": job_list})
        proc = subprocess.run([args.probe], input=payload, capture_output=True,
                              text=True, timeout=600)
        if proc.returncode != 0:
            raise RuntimeError(f"crsprobe failed: {proc.stdout} {proc.stderr}")
        return json.loads(proc.stdout)["results"]

    fwd_results = {(r["src"], r["dst"]): r for r in run_probe(jobs)}

    rt_jobs = []
    for code, m in meta.items():
        if m["points"] is None or code == 4326:
            continue
        fr = fwd_results.get((4326, code))
        if not fr:
            continue
        good = [p for p in fr["points"] if p is not None]
        if good:
            rt_jobs.append({"src": code, "dst": 4326, "points": good})
    rt_results = {(r["src"], r["dst"]): r for r in run_probe(rt_jobs)}

    rows = []
    for code, (category, name) in sorted(codes.items()):
        m = meta[code]
        row = {"epsg": code, "category": category, "name": name}
        pts = m["points"]
        if pts is None:
            row.update(state="unverified", reason="no usable area of use in EPSG db",
                       max_fwd_err_m=None, max_rt_err_m=None, n_points=0,
                       n_failed=0, oracle_disagree=False)
            rows.append(row)
            continue
        if code == 4326:
            row.update(state="verified", reason="identity CRS",
                       max_fwd_err_m=0.0, max_rt_err_m=0.0, n_points=len(pts),
                       n_failed=0, oracle_disagree=False)
            rows.append(row)
            continue
        crs = CRS.from_epsg(code)
        dst_geo = crs.is_geographic
        # pyproj forward (primary reference)
        tr = Transformer.from_crs(4326, code, always_xy=True)
        proj_fwd = [tr.transform(x, y) for x, y in pts]
        # GDAL forward (second reference)
        gx, gy = gdal_transform(4326, code, [p[0] for p in pts], [p[1] for p in pts])
        gdal_fwd = list(zip(gx, gy))
        oracle_dis = max(
            (dist_m(p, g, dst_geo) for p, g in zip(proj_fwd, gdal_fwd)
             if all(math.isfinite(v) for v in p + g)),
            default=0.0)
        fr = fwd_results.get((4326, code), {})
        terrio_fwd = fr.get("points", [])
        fwd_errs, n_failed = [], 0
        for want, got in zip(proj_fwd, terrio_fwd):
            if got is None or not all(math.isfinite(v) for v in want):
                n_failed += 1
                continue
            fwd_errs.append(dist_m(want, tuple(got), dst_geo))
        # roundtrip: terrio(code->4326) applied to terrio's own forward
        # points, compared to the original lon/lat samples.
        rt_errs = []
        rr = rt_results.get((code, 4326), {})
        rt_pts = rr.get("points", [])
        src_pts = [p for p in terrio_fwd if p is not None]
        orig = [pts[i] for i, p in enumerate(terrio_fwd) if p is not None]
        for back, o in zip(rt_pts, orig):
            if back is None:
                n_failed += 1
                continue
            rt_errs.append(dist_m(tuple(back), o, True))
        max_fwd = max(fwd_errs) if fwd_errs else None
        max_rt = max(rt_errs) if rt_errs else None
        if max_fwd is None or n_failed > 0 and len(fwd_errs) == 0:
            state, reason = "unverified", f"transform failed ({fr.get('error', 'point errors')})"
        elif max_fwd <= 0.01 and (max_rt is not None and max_rt <= 0.001):
            state, reason = "verified", "within design summary §5.1 thresholds"
        elif max_fwd <= 1.0:
            state = "declared"
            reason = ("forward err in 0.01-1 m band" if max_fwd > 0.01
                      else f"roundtrip err {max_rt} m > 0.001 m")
        else:
            state, reason = "unverified", f"forward err {max_fwd:.3f} m > 1 m"
        row.update(state=state, reason=reason,
                   max_fwd_err_m=max_fwd, max_rt_err_m=max_rt,
                   n_points=len(pts), n_failed=n_failed,
                   oracle_disagree=bool(oracle_dis > 0.01),
                   oracle_max_disagree_m=oracle_dis)
        rows.append(row)

    n = len(rows)
    counts = {s: sum(1 for r in rows if r["state"] == s)
              for s in ("verified", "declared", "unverified")}
    summary = {
        "total": n,
        "counts": counts,
        "verified_share": counts["verified"] / n if n else 0.0,
        "verified_or_declared_share": (counts["verified"] + counts["declared"]) / n if n else 0.0,
        "oracle": {
            "pyproj": pyproj.__version__,
            "proj": pyproj.proj_version_str,
            "rasterio": rasterio.__version__,
            "gdal": rasterio.__gdal_version__,
            "terrio-crs": "0.3.2 (crates.io, as pinned in Cargo.lock)",
        },
        "thresholds": {"verified_fwd_m": 0.01, "verified_rt_m": 0.001, "declared_fwd_m": 1.0},
        "oracle_disagreements": [r["epsg"] for r in rows if r.get("oracle_disagree")],
    }
    (HERE / "results.json").write_text(json.dumps(
        {"summary": summary, "codes": rows}, indent=1, ensure_ascii=False))
    (HERE / "summary.json").write_text(json.dumps(summary, indent=1, ensure_ascii=False))

    # Generate the kernel CRS table (copy the output to src/crs_table.rs).
    lines = [
        "//! CRS three-state table generated from the conformance set",
        "//! (design summary §5.2). Source: conformance/results.json — do not",
        "//! hand-edit; regenerate with conformance/run_conformance.py after",
        "//! any terrio-crs version change.",
        "//!",
        "//! (epsg, state, max forward error in metres vs PROJ, -1 = none)",
        "pub static CRS_TABLE: &[(u16, &str, f64)] = &[",
    ]
    for r in rows:
        err = r["max_fwd_err_m"]
        err_s = "-1.0" if err is None else f"{err:.6}"
        lines.append(f"    ({r['epsg']}, \"{r['state']}\", {err_s}),")
    lines.append("];")
    (HERE / "crs_table.rs").write_text("\n".join(lines) + "\n")

    print(json.dumps(summary, indent=1, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
