# rust-everything-geo

> 用 Rust 写的、给 AI Agent 用的 GIS 内核：五工具小表面、不变量硬门、每步带证据信封——不重写 GIS，只重写 Agent 真正调用的那条循环。

**rust-everything-geo** is the home of agent-native geospatial
kernels written in Rust — one thin, verified kernel per domain,
built by the "kernel factory" method described at the bottom of
this README. This repository's first kernel is `gis-kernel`
(the Rust crate and binary in this repo).

An agent-native GIS kernel in Rust. It does not try to replace a
desktop GIS. It re-implements the one loop an AI agent actually runs
against geospatial data —

```
inspect → plan → eval → verify → export
```

— as a small, strict tool surface where wrong results fail loudly
instead of passing silently.

## Why

The incumbent way for an agent to "do GIS" is to write GDAL/QGIS
scripts. That path fails in the worst possible way: **silently**. In
our measured head-to-head on a fixed 9-task mixed set (same tasks,
independent NumPy oracle), a naive rasterio/GDAL script baseline
produced **6 silent failures** out of 9 tasks — nodata values counted
as data in NDVI statistics, a declared bilinear resample quietly
executed as nearest, swapped NIR/red bands turning vegetation into
water — every one returning success. This kernel, on the same set:
**7 passes, 2 planted baits intercepted by gates, 0 failures, 0
silent failures.**

The kernel's design follows from that observation:

- **Five tools, real JSON Schemas** (`inspect / plan / eval /
  verify / export`), 700 approximate tokens of schema in total (shipped eval, task T9)
  against a 1,200 budget. No 600-command registry, no
  prose-described parameters, no search-and-guess discovery.
- **Semantic addressing only.** Layers, fields and bands are chosen
  by name (`band:B08`, `field:pop`); ambiguous or missing names are
  explicit errors. There is no integer-index entry point — index
  addressing is where scripted GIS APIs bleed correctness.
- **Invariant gates on every result.** Six gates (CRS consistency,
  nodata pollution, resample legality, extent/resolution/band
  order, topology, area/units) judge the *re-read output*, never
  the operator's self-report. A gate failure is a structured,
  actionable error — `{code, gate, stage, detail, fix_hint}` — so
  the agent can fix its pipeline and retry.
- **Evidence envelopes.** Every eval/export emits a JSON envelope:
  input fingerprints and CRS states, the stage list, gate verdicts,
  loss codes, output fingerprint. Auditability is a data structure,
  not a log file.
- **Writes are permit-gated.** Read-only pipelines run freely; any
  write effect requires a frozen plan and a one-shot permit, with a
  full audit trail.

## Architecture

```
L3 tool surface (this repo)
    5 tools: inspect / plan / eval / verify / export
    real JSON Schema, combined budget ≤ 1,200 tokens (measured 700)
────────────────────────────────────────────────────────────
L2 kernel (this repo)
    handles · evidence envelopes · plan objects · one-shot permits
    capability negotiation (CRS three-state, §5 of the design summary)
    pipelines are transactions: savepoint + rollback
────────────────────────────────────────────────────────────
L1 operators (adapted)
    upstream ToolSpec bodies behind semantic selectors + the
    invariant shell
────────────────────────────────────────────────────────────
L0 reuse layer (pinned libraries — not a fork, no vendoring)
    rustgis-data · rustgis-geom · terrio-crs (pure-Rust PROJ port)
    internal exchange format: FlatGeobuf
```

Built on [RustGIS](https://github.com/opengeos/RustGIS) crates
(`rustgis-data`, `rustgis-analysis`, `rustgis-geom`) pinned at
v0.10.0 / git rev `1e7213595cb993e40c64e98c6fbc12828101c06b` and
consumed as libraries. The kernel links **no GDAL** (verified with
`ldd`); one honesty caveat — the Zstandard decoder inside
`rustgis-data` is C, so the stack is not literally 100% pure Rust
(see `NOTICE.md`). Full design: [`docs/SPEC-SUMMARY.md`](docs/SPEC-SUMMARY.md).

## Geo-Pipe

Pipelines are written in a small pipe language — an operator chain
plus semantic references, deliberately not a scripting language:

```
load @parcels
| buffer 500m as buf
| clip @aoi
| spatial_join layer:zones on within agg field:pop sum as joined
| export
```

```
load @s2
| reproject EPSG:32649 resample bilinear
| clip @aoi
| ndvi nir band:B08 red band:B04 as ndvi
| zonal_stats zones @zones field:zone_id stats mean,count
| export
```

One pipeline is one transaction: intermediates exist only inside
the session, and an output handle is created only when every stage
succeeds **and** every gate passes. `resample` must be written
explicitly — omitting it is a schema error, not a silent default.

Operators: vector `buffer / clip / intersect / spatial_join`;
raster `reproject / clip (mask) / ndvi / zonal_stats`.
Formats: GeoPackage, FlatGeobuf, GeoJSON (vector); GeoTIFF/COG
(raster). Long-tail formats are an out-of-process concern, not a
core-binary one.

## CRS: verified, declared, or refused

The projection engine is a single-source pure-Rust PROJ port with
no published per-code verification — so we built the verification.
213 EPSG codes were sampled inside their areas of use and compared
against PROJ (pyproj) and GDAL (rasterio) references (the two
references disagreed on zero codes):

- **211 verified (99.06%)** — forward error ≤ 0.01 m and round-trip
  ≤ 0.001 m;
- **2 declared** — EPSG:2402 / 2423 (Beijing 1954): forward error
  ~1e-9 m but a **60.72 m round-trip error** inside the engine
  itself; labelled with the measured deviation, and plan warns
  about them;
- **0 unverified** in the must-verify set.

Codes outside the table are `unverified`: their transforms are
delegated to an external PROJ process (reference implementation in
`tools/`, recorded as `fallback-proj` in the envelope), or — if no
fallback is configured — refused with an explicit `CRS_UNVERIFIED`.
An unverified result is never silently substituted. Reproduce or
extend the set with `conformance/run_conformance.py`.

## Boundary accuracy: the 2 mm bug

The upstream operator contract delivers layers in lon/lat, so the
adapter converts — vertices only. A straight projected edge became
a chord: sagitta 8.2 mm on a 1 km edge. That quietly flipped a
spatial join for a point sitting 2 mm inside its zone, and bent
long-edge overlays by up to **392 mm** (clip, 5 km case). The fix
densifies edges in the native plane before conversion, with the
segment length solved from the measured chord deviation (residual
bound 0.05 mm), and it is verified, not asserted:

| Case (vs GEOS oracle) | Before | After |
|---|---|---|
| clip, 5 km edges — max boundary deviation | 392.0 mm | 0.033 mm |
| intersect, 5 km — max boundary deviation | 196.4 mm | 0.050 mm |
| buffer, 20 km edge — representation deviation | 141.7 mm | 0.028 mm |
| spatial_join, 100k points — zone counts vs GEOS | 98/100 | 100/100 |

Points within ε = 1 mm of a join boundary are flagged
`boundary_ambiguous` in the output and counted in the envelope
rather than silently assigned (2,000 near-boundary test points:
94 flagged, exactly matching the oracle). Envelope stages for the
overlay operators record what the densification did
(`path{densified, segments_added, residual_bound_m}`).

## Measured results

All numbers below were measured locally on the development machine
(a throttled 1.5-vCPU VM — treat ratios, not absolutes, as the
portable part). Per the project's number discipline, nothing here
is quoted from any upstream README.

| Measurement | Result | Scope |
|---|---|---|
| Cold start | **2.8–6.3 ms** | process start → first inspect response, release build |
| CRS conformance | **211/213 verified (99.06%)** | §5 set; PROJ + GDAL references, 0 disagreements |
| Silent failures | **0** | vector eval 9/9 with 2/2 baits intercepted; mixed set 7 pass + 2 intercepted vs GDAL baseline's 6 silent failures |
| spatial_join | **0.386 s vs 0.959 s (2.5× faster)** | 100k points × 100 zones, median of 3, vs Shapely/GEOS |
| NDVI | 17.86 s vs 13.43 s (1.33× slower) | 8000×8000, 2 bands, vs rasterio; outputs pixel-identical (max diff 0.0) |
| buffer | 25.26 s vs 2.40 s (**10.5× slower**) | 100k points, vs GEOS — upstream operator body; see limitations |
| clip / zonal / reproject | 7.0× / 6.5× / 4.0× slower | 8000×8000-class scenes vs GDAL |
| PROJ fallback task | 1.484 s → **0.254 s** | persistent-worker channel; repeat eval in one session ~25× faster |
| Schema surface | **700** approx. tokens | budget ≤ 1,200 |
| Release binary | 38.8 MiB; 335 host-target deps; 0 desktop crates; no GDAL linked | `cargo tree` deduplicated count |
| Tests | **34/34 integration tests** | plus the two eval sets above |

## Quick start

Requirements: a stable Rust toolchain (developed against
rustc 1.100.0). The first build clones the pinned RustGIS revision
and compiles a large dependency closure — expect several minutes.

```bash
cargo build --release
cargo test --release
# one integration test drives the PROJ fallback worker and needs a
# Python with pyproj (pip install pyproj), as python3 on PATH or via
# GIS_KERNEL_TEST_PYTHON=/path/to/python
```

Run the end-to-end vector eval (needs `pip install shapely`):

```bash
python3 eval/run_eval.py --bin target/release/gis-kernel
# → 9/9 tasks, both planted baits intercepted
```

Talk to the server (line-delimited JSON-RPC over stdio):

```bash
GIS_KERNEL_ENVELOPE_DIR=./envelopes ./target/release/gis-kernel
{"id":1,"method":"tools/list","params":{}}
{"id":2,"method":"tools/call","params":{"name":"inspect","arguments":{"source":"fixtures/parcels_utm.gpkg"}}}
{"id":3,"method":"kernel/ping","params":{}}
```

To enable the PROJ fallback for unverified CRS codes, point the
kernel at the reference worker (any process speaking the same
newline-JSON protocol works):

```bash
GIS_KERNEL_PROJ_FALLBACK="python3 tools/proj_fallback.py" ./target/release/gis-kernel
```

## Repository layout

- `src/` — kernel, Geo-Pipe parser, operator adapter, raster
  operators, verify gates, generated CRS table
- `schemas/` — the five tools' JSON Schemas (the normative surface)
- `tests/` — integration suites, including the boundary regression
  sets under `tests/data/` with their frozen Shapely oracles
- `eval/` — the end-to-end vector eval and its recorded results
- `conformance/` — the CRS conformance programme and its results
- `tools/proj_fallback.py` — reference PROJ fallback worker (pyproj)
- `fixtures/` — deterministic test fixtures (`cargo run --bin
  mkfixtures -- fixtures` regenerates them)
- `docs/SPEC-SUMMARY.md` — the design summary the code comments
  cite as "design summary §N"

## Known limitations

- **LLM-relative metrics are not measured yet.** Pass@1 / Pass@3
  and completion-token comparisons against a GDAL-script baseline
  need a model-call budget that has not been spent; the harness
  and task sets are ready. (A product-length proxy — 118 vs 1,359
  approximate tokens of pipeline text vs baseline script on the
  mixed set — is recorded in the project reports but is *not* the
  completion-token metric and is not claimed as such.)
- **GeoParquet export is not implemented** (vector export today:
  GeoPackage, FlatGeobuf, GeoJSON).
- **Raw speed vs GDAL/GEOS is mixed**: spatial_join wins, NDVI is
  close, and buffer/large-raster operators lose by 4–10× (upstream
  operator bodies, single-threaded sampling). What the kernel
  sells is correctness and auditability, not benchmark wins.
- **One unreproduced anomaly is on record**: a single early
  benchmark run emitted a half-resolution NDVI output with no
  error; seven subsequent runs were full-resolution and
  pixel-identical to the oracle. It is logged, not explained away;
  callers can assert on the `size` field of inspect responses.
- **Session memory (§6 of the design summary) is designed, not
  implemented**; handles live for one server process.
- Reproject outputs above 10M pixels are explicitly refused (a
  stated design limit, reported as an error — never a silent
  downscale).

## Methodology

This kernel is the first product of a "kernel factory" approach:
for each geospatial domain, identify the thin slice an agent
actually calls, audit an existing open-source chassis at code
level, reuse it as pinned libraries, build the small agent-native
surface yourself, and — the expensive part — build the
verification assets (conformance sets, independent oracles,
planted silent-failure baits) that make the result trustworthy.
Rewriting is cheap; verification is the cost and the moat. The
full methodology specification will be published separately.

## License

Apache License, Version 2.0 — see [`LICENSE`](LICENSE) and
[`NOTICE.md`](NOTICE.md) for the upstream RustGIS attribution and
redistribution notes.
