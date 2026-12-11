# Design summary

This document is the public design summary for `gis-kernel`. Code comments
refer to it as "design summary §N"; the numbering below is the contract
those references point at. It describes the design **as built** in
v0.1.0; where the implementation deliberately deviates from an earlier
plan, the deviation is stated.

## §0 Positioning and non-goals

The kernel does not re-implement GIS. It re-implements only the loop an
AI agent actually runs against GIS data:

```
inspect (see the data) → plan (freeze a plan) → eval (run one pipeline)
→ verify (invariant gates) → export (export with evidence)
```

Design constraints:

1. **Small surface, fully present.** Exactly 5 tools, all schemas resident
   in context, combined budget ≤ 1,200 tokens. No search/discover
   indirection.
2. **Invariants are hard gates.** Every `eval` result must pass the
   verify gates before it counts as success. Failure is a structured,
   first-class value, not a log line.
3. **Fail fast, short feedback.** A gate failure returns a structured
   error (§4.3) the agent can act on to fix its pipeline and retry.

Non-goals: desktop GUI / map canvas / symbology / layout; the complete
format universe (long-tail formats are handled by out-of-process
conversion, not by the core binary); hand-rolled projection or geometry
algorithms (projection is `terrio-crs`, geometry is GeoRust `geo` +
`i_overlay`); a general agent runtime (this is a tool surface agents
call, not an agent loop); pixel-level GUI automation as a primary path.

## §1 Architecture

```
L3 tool surface (this repo)
    5 tools: inspect / plan / eval / verify / export, real JSON Schema,
    combined budget ≤ 1,200 tokens (measured: 700)
────────────────────────────────────────────────────────────
L2 kernel (this repo)
    five primitives: handles / evidence envelopes / plan objects /
    one-shot permits / capability negotiation (CRS three-state)
    pipelines are transactions: savepoint + rollback (§3.4)
────────────────────────────────────────────────────────────
L1 operators (adapted)
    upstream rustgis-analysis ToolSpec bodies behind a semantic
    selector + invariant shell written here
────────────────────────────────────────────────────────────
L0 reuse layer (pinned libraries, not forked)
    rustgis-data / rustgis-geom / terrio-crs (pure-Rust PROJ port)
    internal exchange format: FlatGeobuf
```

Pinned upstream: RustGIS v0.10.0, git revision
`1e7213595cb993e40c64e98c6fbc12828101c06b` (see `NOTICE.md`). Boolean
operations use `i_overlay` 9.2.1 (the version upstream locks; the
`geo`-bundled 4.5 line is avoided — it can loop or drop contours on
valid polygons).

Purity note: the stack links no GDAL (verified with `ldd`). It is not
100% pure Rust: `rustgis-data` compiles a C Zstandard decoder, and
`libsqlite3-sys` / `zstd-sys` are statically linked through the
dependency closure.

**Deviation (reproject).** `reproject`/`warp` is self-implemented in
this repo rather than adapted from upstream: the upstream warp
hard-wires the terrio transformer, which would silently use an
unverified transform for CRS codes the conformance set has not
verified, defeating §5.3. The self-implemented warp takes a pluggable
`Transformer` backend. `zonal_stats` still calls the upstream body;
GeoTIFF I/O still goes through `rustgis-data`.

## §2 Tool surface (5 tools)

Discipline:

- Exactly 5 tools: `inspect / plan / eval / verify / export`.
- Every parameter is a **real JSON Schema** (machine-checkable
  type/enum/minimum constraints in the schema itself). Requests are
  validated at runtime; a validation failure returns `SCHEMA_INVALID`
  instead of being guessed at. Prose-described parameters are
  forbidden.
- Combined schema budget ≤ 1,200 approximate tokens (minified JSON
  length / 4, rounded up). Measured for v0.1.0: **700** (shipped eval, task T9).
- No search/discover tools; capability discovery is the §5 three-state
  summary, not a tool.

Tools (shapes abbreviated; the normative schemas are in `schemas/`):

- **inspect** (read-only): register a file or re-describe a handle —
  kind, CRS with three-state (§5.2), bbox/size, bands **by name**,
  fields, and any read losses (LossCodes, §4.2).
- **plan** (read-only): freeze a Geo-Pipe draft (§3); returns a plan
  id, the derived effect set, whether a permit is required (§7), and
  warnings (e.g. a `declared`, not `verified`, CRS).
- **eval** (executes): run a frozen plan (read-only pipelines may skip
  plan; see §7.1). Output is the evidence envelope (§4.4).
- **verify** (read-only): run the §4.1 gates against any handle after
  the fact (eval already embeds verify; this is for re-checking).
- **export** (writes a file; permit-gated): write a handle to a target
  format with its loss list; supports `strict` + `allow[]` (§4.2).
  The file is re-read after writing and checked; under `strict`, an
  un-allowed loss deletes the temporary file and fails with
  `LOSS_BLOCKED` — no half-finished outputs.

Driver: the binary speaks line-delimited JSON-RPC over stdio
(`tools/list`, `tools/call`, plus the reviewer channel
`review/approve` and `kernel/audit`, which are not agent tools).

## §3 Geo-Pipe

```
pipe    := stage ("|" stage)*
stage   := verb arg* ("as" NAME)?
arg     := quantity | selector | "@"NAME     // @name binds plan inputs
quantity:= NUMBER UNIT                       // unit required: m|km|deg|px
selector:= "layer:"NAME | "band:"NAME | "field:"NAME | "where:"EXPR
```

The language expresses an operator chain plus semantic references; it
is deliberately not a Turing-complete scripting language.

### §3.2 Semantic selectors — no integer indexing

Layers, bands and fields are selected **by name only**
(`band:B04`, `layer:parcels`, `field:area_ha`). A missing name returns
`SELECTOR_NOT_FOUND`; an ambiguous one returns `SELECTOR_AMBIGUOUS`.
Nothing is ever guessed by position. (Integer vertex/band indexing is
the main error source in scripted GIS APIs; it has no entry point
here.) Index operators declare the band *roles* they need; before
eval, the bound bands are checked against those roles (§4.1
band-order gate). Spatial predicates are semantic names
(`within @aoi`, `intersects layer:roads`).

Examples:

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

### §3.4 Transactions

One pipeline is one transaction. Intermediate results live only
inside the kernel session (semantic name + generational handle). Only
when **all** stages succeed **and** all gates pass does an output
handle come into existence; on any failure the intermediates are
discarded wholesale and the session returns to its pre-eval state.
Files are not rolled back — `export` is a separate, separately
authorised action outside the pipeline transaction, by design.

## §4 Invariants and evidence

### §4.1 The six verify gates

Every gate judges the **re-read output**, never the operator's
self-report.

| Gate | What is checked | Failure codes |
|---|---|---|
| CRS consistency | Re-read output CRS vs the plan's declared target (EPSG code + key WKT2 parameters); mixed input CRS with no explicit reproject stage fails | `CRS_MISMATCH` / `CRS_UNDECLARED` |
| nodata pollution | For statistical operators, the output nodata mask must equal the theoretical propagation of the input masks; statistics must not have counted nodata values as data | `NODATA_POLLUTION` |
| resample legality | Resample method must fit the data type (categorical/label data: `nearest` only) and must match what the plan declared; an undeclared method is already rejected at schema level | `RESAMPLE_ILLEGAL` |
| extent / resolution / band order | Output bbox vs theoretical bbox (1-pixel tolerance); resolution vs declared; band order checked **by name** (catches B04/B08 swaps) | `EXTENT_DRIFT` / `RES_DRIFT` / `BAND_ORDER` |
| topology | Per-feature geometry validity (self-intersection, unclosed rings, empty geometry); overlay outputs additionally checked for non-manifold edges and anomalous fragment counts | `GEOM_INVALID` / `TOPOLOGY_FRAGMENT` |
| area / units | Areas and lengths recomputed; planar vs geodesic basis must match the operator's registered declaration; units must match the §3 quantity declaration; aggregate conservation within 0.1% | `UNIT_MISMATCH` / `AREA_NOT_CONSERVED` |

Gates that do not apply to a dataset kind report `not_supported`
honestly (e.g. topology for rasters) instead of fake-passing.

### §4.2 LossCodes and the strict gate

Read/write losses use the upstream LossCode mechanism: four loss
kinds (Dropped / Changed / Approximated / Assumed), stable string
codes, each with a meaning and an action, returned structurally as
`{code, kind, text, action}`. `eval` and `export` accept `strict`
plus `allow[]`: under `strict`, any loss not explicitly allowed fails
the action with `LOSS_BLOCKED` and the full loss list; without
`strict`, losses still land in the evidence envelope — they are never
swallowed. Codes, once published, never change meaning.

### §4.3 Failure shape (uniform)

```jsonc
{ "ok": false,
  "error": { "code": "NODATA_POLLUTION",   // stable code
             "gate": "nodata",             // which gate / layer
             "stage": 3,                   // pipeline stage, when applicable
             "detail": "zonal mean includes nodata value 0 in 12.4% of pixels",
             "fix_hint": "mask nodata before zonal_stats or add stage: mask_nodata" },
  "partial_evidence": { /* inputs and completed-stage checks */ } }
```

`detail` must be a machine-checkable fact (with numbers); `fix_hint`
must point at an action the agent can actually take. Tool failures are
returned as result values in this shape, never as protocol errors.

### §4.4 Evidence envelope (eval/export)

```jsonc
{ "ok": true,
  "envelope_version": 1,
  "plan_id": "pl_3", "permit_id": "pm_…|null",
  "inputs":  [ {"handle":"ds_7_1","fingerprint":"sha256:…","crs_state":"verified"} ],
  "stages":  [ {"i":1,"op":"buffer","params":{…},"workplane":"geodesic"} ],
  "verify":  { "passed": ["crs","topology"], "failed": [] },
  "loss":    [ /* LossCode entries, possibly empty */ ],
  "output":  { "handle":"ds_11_1","fingerprint":"sha256:…",
               "summary": { /* inspect-shaped summary */ } },
  "capabilities_used": [ {"what":"format:gpkg:write","state":"verified"} ] }
```

Envelopes are written to disk per eval/export (directory selectable
via `GIS_KERNEL_ENVELOPE_DIR`) and are the raw material for the
silent-failure accounting in §8. Two accounting extensions landed
with the boundary-accuracy fixes: spatial_join stages record
`boundary_ambiguous` / `boundary_epsilon_m` (rows within ε = 1 mm of
a decision surface are flagged in the output instead of being
silently assigned), and buffer/clip/intersect stages record a `path`
object `{densified, segments_added, residual_bound_m, inputs[]}`
documenting the pre-conversion edge densification (see README,
"Boundary accuracy").

## §5 CRS verification (terrio-crs conformance set)

`terrio-crs` is a single-source pure-Rust port of PROJ with no
published per-code verification table, so CRS is the highest-risk
cell of the design and gets its own conformance programme
(`conformance/` in this repo).

### §5.1 How the set is built

- References: PROJ via pyproj (primary) and GDAL via rasterio
  (secondary), cross-checked per point; the shipped run had **zero**
  disagreements between the two references.
- Sampling: per EPSG code, a 5×5 grid inside the code's area of use
  (inset); forward and round-trip transforms are both run.
- Criteria (per code): forward error ≤ 0.01 m **and** round-trip
  error ≤ 0.001 m → `verified`; forward ≤ 1 m but round-trip over
  the limit → `declared`; anything else / transform failure →
  `unverified`.
- Must-verify set (213 codes, enumerated from the EPSG database, not
  hand-listed): geographic 4326/4490; 3857/3395; UTM zones
  (32643–32653 plus a global spread and two southern zones); all
  CGCS2000 Gauss–Krüger codes (64); all Beijing 1954 codes (64);
  all Xi'an 1980 codes (64).
- Result shipped in v0.1.0: **211 verified (99.06%), 2 declared,
  0 unverified.** The 2 declared codes (EPSG:2402, EPSG:2423 —
  Beijing 1954) have near-perfect forward transforms (~1e-9 m) but a
  60.72 m round-trip error inside terrio itself; they are labelled
  `declared` with the measured deviation, and plan surfaces the
  warning.
- Transforms involving datum grid shifts need a grid-equipped
  reference; without one the code stays `unverified` — an approximate
  no-grid result may never be presented as verified.

### §5.2 Three states and propagation

One table drives everything: `inspect` returns `crs.state`, `plan`
emits warnings from it, the strict gate reads it. The table ships as
data (`src/crs_table.rs`, generated from `conformance/results.json`)
and **must be regenerated after any terrio-crs upgrade**.

### §5.3 Fallback route (as built)

For a code that is `unverified` (including codes not in the table):

1. The transform is delegated to an external PROJ-equivalent process
   configured via `GIS_KERNEL_PROJ_FALLBACK` — the reference
   implementation is `tools/proj_fallback.py` (pyproj, i.e. the
   official PROJ binding), spoken to over a persistent-worker,
   newline-delimited JSON protocol (one process per kernel session,
   not one process per call). The envelope records
   `capabilities_used: crs:EPSG:xxxx = fallback-proj`, and plan
   pre-declares the `process:external:crs-fallback-proj` effect
   (§7.1). Under `strict`, the automatic fallback becomes a manual
   release: plan → review/approve → eval with permit.
2. If no fallback is configured, the kernel fails explicitly with
   `CRS_UNVERIFIED`. The unverified terrio result is never silently
   substituted.

## §6 Session memory (designed; not yet implemented)

The design adapts a two-pane session-memory protocol to tool turns:
a lower pane holding the current sub-task's raw tool turns
(complete inputs, complete envelopes, handle summaries), and an
upper pane holding *decision turns* — the observation that triggered
a decision, the decision text (plan), and the executed action. A
turn is promoted to the upper pane before the lower pane is cleared.
A forced-review rule applies: 8 consecutive evals on one sub-task
without a new plan make the kernel set `review_due` and refuse the
9th eval until a plan (including "keep the current plan") is
submitted. Upper-pane turns must be persisted to a task ledger
before they slide out; a failed persist blocks the slide-out rather
than silently evaporating.

**Status in v0.1.0: not implemented.** The kernel currently keeps a
per-process handle table only; handles (`ds_<pid>_<generation>`) are
valid within one server process, and a stale handle is distinguished
(`STALE_HANDLE`) from an unknown one (`HANDLE_NOT_FOUND`).

## §7 Security and authorisation

### §7.1 Write operations: the policy flow

Adapted from the upstream policy model (plan → review → permit,
fail-closed effects):

```
agent submits plan → kernel derives the effect set → plan is frozen
→ a reviewer approves → a one-shot Permit is issued → eval/export
carries the Permit and executes; scope is re-checked before running
```

- Read-only pipelines (inspect/verify, and evals whose outputs are
  session handles only) derive an empty effect set and need no
  permit. Any write effect — `file:write` (export), a process-external
  CRS fallback, etc. — makes `permit_required: true`.
- Permits are **one-shot** and bound to plan id + input generation.
  Reuse returns `PERMIT_USED`; a permit bound to a different plan
  returns `PERMIT_INVALID`; a write without a permit returns
  `PERMIT_REQUIRED`. Every issuance, consumption and refusal is
  recorded in the audit log (`kernel/audit`).
- Fail-closed: an operator without a declared effect set is treated
  as requiring review by default.
- Remembered approvals may only be reused on an exact match (same
  plan text hash + same input fingerprints), never fuzzily.

### §7.2 Out of scope for v0.1.0

No pixel/GUI actuation layer ships in v0.1.0, so the additional
confinement rules for such a layer (process allow-listing,
permit-gated save/export actions, loopback-only binding, emergency
stop) are design requirements for future work, not implemented
behaviour.

## §8 Evaluation

Task sets (fixed, shipped in this repo / referenced by the reports):

- **Vector set** (`eval/run_eval.py`, 9 tasks): buffer / clip /
  intersect / spatial_join against analytic geometry and Shapely
  (GEOS) oracles, plus two planted silent-failure baits (mixed-CRS
  clip; self-intersecting bowtie buffer) and permit-discipline
  checks.
- **Mixed set** (9 tasks): raster tasks against an independent NumPy
  oracle, run against both this kernel and a naive rasterio/GDAL
  script baseline; includes nodata traps, a resample-legality bait
  and a band-swap bait.
- **CRS conformance set** (§5.1): 213 codes.
- **Boundary sets**: a distance ladder around a zone boundary
  (0 / 0.5 mm / 2 mm / 1 cm / 10 cm / 1 m, both sides), 10,000
  uniform random points and 2,000 near-boundary points against a
  Shapely oracle; long-edge (1 / 5 / 20 km) clip/intersect/buffer
  cases against GEOS.

Acceptance lines and v0.1.0 results (all measured locally; see
README's benchmark table for the numbers and their exact scopes):

| Line | Threshold | v0.1.0 |
|---|---|---|
| Cold start | ≤ 500 ms | 2.8–6.3 ms |
| Numeric error (raster vs GDAL, aligned grid) | 99th pct ≤ 1 quantisation step | 0.055 / 0.75 (band 1/2), 0 mask disagreements |
| Geometric agreement (vector vs GEOS) | relative ≤ 0.1% | clip/intersect 5.8e-12 (small fixtures); long-edge boundary deviation ≤ 0.05 mm after the densification fix |
| **Silent-failure rate (adversarial sets)** | **= 0** | **0** on both eval sets (baits intercepted, traps handled) |
| CRS conformance | verified ≥ 90%, three-state labels correct, fallback walked end-to-end | 99.06% verified; fallback + strict release both exercised |
| Pass@1 / Pass@3 vs baseline | ≥ baseline / ≥ baseline + 10 pp | **not measured** (needs an LLM call budget; the baseline harness and task sets are ready) |
| Completion tokens vs baseline | ≤ 60% of baseline | **not measured** (same reason; a product-length proxy — 118 vs 1,359 approximate tokens of pipeline text vs baseline script on the mixed set — is recorded but is *not* this metric) |

### §8.4 Number discipline

Every acceptance number must be produced by local measurement.
Performance or accuracy figures published by upstream projects or by
other agent-GIS projects are never used as this project's results;
where they are mentioned at all, they are labelled unverified.
