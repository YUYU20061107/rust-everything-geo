# Changelog

## 0.1.0 — 2026-12-08

First public release. An agent-native GIS kernel in Rust: the
`inspect → plan → eval → verify → export` loop as a five-tool surface
with invariant gates and evidence envelopes, built as a thin original
layer over pinned RustGIS crates (v0.10.0, git rev
`1e7213595cb993e40c64e98c6fbc12828101c06b`; library-level reuse, not a
fork — see `NOTICE.md`).

### Kernel and tool surface

- Five tools — `inspect / plan / eval / verify / export` — with real
  JSON Schemas (`schemas/`), combined size 700 approximate tokens
  against a 1,200 budget. Driven over line-delimited JSON-RPC on
  stdio; tool failures return as structured values
  (`{code, gate, stage, detail, fix_hint}` + partial evidence), never
  as protocol errors.
- Stable generational handles (`ds_<pid>_<gen>`); stale vs unknown
  handles are distinguished (`STALE_HANDLE` / `HANDLE_NOT_FOUND`).
- Semantic addressing only: layers, fields and bands are selected by
  name; ambiguous or missing names are explicit errors. No integer
  indexing anywhere in the surface.
- Geo-Pipe pipeline language: one pipeline = one transaction
  (savepoint semantics; a failed stage discards all intermediates).

### Operators and gates

- Vector operators via the upstream ToolSpec bodies behind an
  adapter: `buffer / clip / intersect / spatial_join`.
- Raster operators: `reproject` (self-implemented so the CRS
  transformer is pluggable, see below), `clip` (polygon mask),
  `ndvi` (bands by semantic name/role), `zonal_stats` (upstream body).
- Six verify gates judged on re-read output: CRS consistency,
  nodata pollution, resample legality, extent/resolution/band-order,
  topology, area/units. Non-applicable gates report `not_supported`.
- Policy: read-only pipelines run permit-free; any write effect
  requires a frozen plan and a one-shot permit
  (`PERMIT_REQUIRED` / `PERMIT_INVALID` / `PERMIT_USED`), with a full
  audit log. Exports write to a temporary sibling file first and are
  re-read and verified; under `strict`, an un-allowed LossCode blocks
  the export and deletes the temp file — no half-finished outputs.
- Evidence envelope per eval/export: input fingerprints and CRS
  states, stage list, gate verdicts, LossCodes, output fingerprint
  and summary, capabilities used.

### CRS verification

- Conformance programme for the pure-Rust PROJ port (`terrio-crs`
  0.3.2): 213 EPSG codes sampled in their areas of use and compared
  against PROJ (pyproj) and GDAL (rasterio) references — the two
  references disagreed on zero codes. Result: **211 verified
  (99.06%), 2 declared, 0 unverified**. The two declared codes
  (EPSG:2402 / 2423) are a genuine upstream finding: forward error
  ~1e-9 m but a 60.72 m round-trip error inside terrio.
- Three-state table (`verified / declared / unverified`) shipped as
  generated data (`src/crs_table.rs`) and read by inspect, plan
  warnings and the strict gate alike.
- Fallback for unverified codes: an external PROJ-equivalent process
  (`GIS_KERNEL_PROJ_FALLBACK`; reference implementation
  `tools/proj_fallback.py`), recorded as `fallback-proj` in the
  envelope. Unconfigured fallback fails explicitly with
  `CRS_UNVERIFIED` — the unverified result is never substituted
  silently. Under `strict`, fallback requires plan + permit.

### Performance pass

- The fallback channel became a persistent worker (newline-delimited
  JSON, transformers cached per CRS pair) with a batched transform
  API: external-process spawns per fallback eval went from 8 to 1
  (first) / 0 (subsequent in the same session). Fallback task time
  1.484 s → 0.254 s; a repeated eval in the same process improved
  ~25× (1.712 s → 0.067 s).
- Raster clip computes its pixel mask once instead of per band
  (eval stage 16.4 s → 5.75 s on an 8000×8000 scene); zonal stats
  evaluate per-zone windows instead of full-frame scans per zone
  (14.1 s → 4.39 s), with per-zone counts verified identical.
- Cold start 2.8–6.3 ms (process start to first inspect response).

### Boundary-accuracy fixes

- **spatial_join mis-assignment (2 mm)**: the adapter's lon/lat
  round-trip converted vertices only, replacing projected straight
  edges by chords (sagitta 8.2 mm on a 1 km edge); a point 2 mm
  inside a zone was assigned to its neighbour. Fix: edges are
  densified in the native plane before conversion, with the segment
  length solved from the measured chord deviation (residual bound
  0.05 mm). Rows within ε = 1 mm of a decision surface are now
  flagged `boundary_ambiguous` in the output and counted in the
  envelope instead of being silently assigned. Oracle checks:
  10,000 random points and 2,000 near-boundary points, zero
  assignment/flag disagreements vs Shapely; zone counts 100/100
  vs GEOS (were 98/100).
- **Same chord risk in clip / intersect / buffer**: measured before
  fixing — clip boundary deviation 392.0 mm on a 5 km edge case,
  intersect 196.4 mm, buffer 141.7 mm at a 20 km edge. After
  extending densification to the whole round-trip path (and fixing
  an orientation blind spot in the segment-length solver), all
  adversarial cases measure ≤ 0.05 mm boundary deviation. The three
  operators' envelope stages record
  `path{densified, segments_added, residual_bound_m, inputs[]}`.

### Measured baseline (local, this release)

- 34 integration tests green; vector eval 9/9; mixed kernel-vs-GDAL
  task set: kernel 7 pass + 2 baits intercepted + 0 failures, naive
  GDAL-script baseline 3 pass + 6 silent failures.
- Dependency closure: 335 host-target packages (cargo tree,
  deduplicated by name+version); release binary 38.8 MiB; no GDAL
  dynamically linked; zero desktop/GUI crates in the closure.

### Known limitations (as of 0.1.0)

- The LLM-relative metrics (Pass@1 / Pass@3 and completion tokens
  vs a GDAL-script baseline) are **not measured yet**; the harness
  and task sets are ready, the model-call budget was not spent.
- GeoParquet export is not implemented (vector export: GeoPackage,
  FlatGeobuf, GeoJSON; raster export: GeoTIFF/COG).
- `buffer` remains ~10× slower than GEOS on point sets (upstream
  operator body); large-raster clip/zonal/reproject are 4–7×
  slower than GDAL. The kernel's measured advantage is correctness
  and auditability, plus spatial_join speed (2.5× vs Shapely on
  100k points) and millisecond cold start.
- One unreproduced anomaly on record: a single early benchmark run
  produced a half-resolution NDVI output with no error; 7 later
  runs were full-resolution and pixel-identical to the oracle. It
  is logged and monitored (callers can assert on the `size` field
  of inspect responses), not explained away.
- The §6 session-memory design (two-pane, forced review) is not
  implemented yet; handles live for one server process.
- Reproject outputs above 10M pixels are explicitly refused
  (design limit, reported as an error, not silently downscaled).
