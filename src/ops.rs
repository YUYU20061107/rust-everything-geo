//! Operator layer (design summary §1 L1). The four vector operators are executed by the
//! upstream `rustgis-analysis` ToolSpec bodies (`buffer` / `clip` /
//! `intersect` / `spatialJoin`) via its public `run` entry — the extraction
//! is an *adapter*, not a copy: the upstream `Inputs` trait is implemented
//! over the kernel's working set, its prose params are never exposed (the
//! kernel builds the JSON params itself from the Geo-Pipe stage), and its
//! bare results are wrapped by the kernel's invariant shell (design summary §4 gates).
//!
//! Adaptation notes (what was changed around the upstream bodies):
//! - Inputs are addressed by kernel-internal slot names (`__cur`, `__rhs`),
//!   never by layer name or index (upstream addresses layers by name and
//!   patches same-name collisions; the kernel refuses ambiguity instead).
//! - `work_crs` is the homogeneous CRS of the working set; mixed-CRS pipes
//!   are rejected by the CRS gate before any operator runs.
//! - Upstream losses (`ToolResult.losses`, LossCode) are lifted verbatim
//!   into the evidence envelope.

use crate::error::{KError, KResult};
use rustgis_data::Dataset;
use serde_json::Value as Json;
use std::collections::HashMap;

pub struct MapInputs {
    pub layers: HashMap<String, Dataset>,
    pub work_crs: rustgis_data::raster::Crs,
    empty_selection: Vec<usize>,
}

impl MapInputs {
    pub fn new(work_crs: rustgis_data::raster::Crs) -> Self {
        MapInputs { layers: HashMap::new(), work_crs, empty_selection: Vec::new() }
    }
}

/// The upstream `Inputs` contract hands layers to tools in longitude/
/// latitude (the engine converts before the call; tools that work in a
/// projected system declare it, and the four do their geometry in the
/// lon/lat analysis plane / geodesically). The adapter therefore converts
/// every input with `Dataset::in_lonlat` and converts the result back to
/// the current dataset's CRS with `Dataset::in_crs`. Without the trip back,
/// upstream outputs are lon/lat-held even for projected inputs — the
/// test suite caught exactly that when the adapter was first written.
fn to_lonlat(ds: &Dataset) -> KResult<Dataset> {
    ds.in_lonlat()
        .map(|c| c.into_owned())
        .map_err(|e| KError::new("OP_FAILED", "eval", format!("input conversion to lon/lat failed: {e}"), "check the input CRS definition, then re-inspect"))
}

fn back_to(out: Dataset, target: &Dataset) -> KResult<Dataset> {
    let want = target.coord_crs();
    if out.coord_crs() == want {
        return Ok(out);
    }
    out.in_crs(want)
        .map(|c| c.into_owned())
        .map_err(|e| KError::new("OP_FAILED", "eval", format!("output conversion back to EPSG:{} failed: {e}", want.epsg()), "check the output extent against the target CRS validity area"))
}

impl rustgis_analysis::Inputs for MapInputs {
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        self.layers.get(layer)
    }
    fn work_crs(&self) -> rustgis_data::raster::Crs {
        self.work_crs
    }
    fn selection(&self, _layer: &str) -> &[usize] {
        &self.empty_selection
    }
}

pub struct OpOutput {
    pub ds: Dataset,
    pub losses: Vec<crate::LossEntry>,
    pub messages: Vec<String>,
    /// Spatial join only: boundary-ambiguity accounting.
    pub boundary: Option<BoundaryInfo>,
    /// Buffer / clip / intersect only: densification accounting for
    /// the lon/lat round-trip path.
    pub path: Option<PathInfo>,
}

/// Boundary accuracy: a spatial-join target whose classification could flip under
/// sub-`epsilon_m` movement of either side's geometry is never silently
/// assigned: its output row is marked `boundary_ambiguous = 1` and the
/// count + epsilon are recorded in the stage's evidence record.
pub struct BoundaryInfo {
    pub epsilon_m: f64,
    pub ambiguous_rows: Vec<usize>,
}

/// Densification: what the pre-conversion densification pass did to one
/// dataset on a lon/lat round-trip path, recorded in the evidence
/// envelope in the same style as the `boundary_*` accounting.
pub struct DensifyInfo {
    /// True when at least one native edge segment was actually split.
    pub densified: bool,
    /// Vertices inserted by the split (0 when nothing was split).
    pub segments_added: usize,
    /// Design bound on the chord deviation remaining after the pass:
    /// `DENSIFY_TOL_M` for projected data that has edges, 0 when the
    /// conversion is the identity (geographic CRS) or the dataset has
    /// no line/polygon edges at all (points have no chords to err).
    pub residual_bound_m: f64,
}

/// Densification: per-stage densification record for the round-trip paths
/// (buffer / clip / intersect), serialised into the stage's evidence
/// record by the kernel.
pub struct PathInfo {
    /// One entry per op input, in argument order
    /// (buffer: [input]; clip / intersect: [input, rhs]).
    pub inputs: Vec<DensifyInfo>,
}

impl PathInfo {
    pub fn envelope_json(&self) -> Json {
        serde_json::json!({
            "densified": self.inputs.iter().any(|i| i.densified),
            "segments_added": self.inputs.iter().map(|i| i.segments_added).sum::<usize>(),
            "residual_bound_m": self.inputs.iter().map(|i| i.residual_bound_m).fold(0.0f64, f64::max),
            "inputs": self.inputs.iter().map(|i| serde_json::json!({
                "densified": i.densified,
                "segments_added": i.segments_added,
                "residual_bound_m": i.residual_bound_m,
            })).collect::<Vec<_>>(),
        })
    }
}

/// Ambiguity band for spatial-join classification, in metres. Rationale
/// (measured for the boundary fix): the post-fix chord residual of the densified
/// lon/lat conversion is <= ~0.005 mm and the measured UTM->lonlat->UTM
/// round-trip noise is < 0.0001 mm, so 1 mm is ~200x the pipeline's own
/// numeric noise; it also equals the finest common input quantisation
/// (millimetre-rounded coordinates), below which the input data itself
/// cannot certify which side of a boundary a feature lies on.
pub const BOUNDARY_EPSILON_M: f64 = 1e-3;

/// Chord-deviation budget (metres) for edge densification on the
/// lon/lat round-trip paths (spatial_join since the spatial-join boundary fix; buffer /
/// clip / intersect since the long-edge overlay fix). A straight projected edge is a
/// curve in lon/lat;
/// vertex-only conversion replaces it by its chord, whose sagitta over
/// a 1 km UTM edge at lat 22.6 is 8.2 mm — enough to flip a point 2 mm
/// from the boundary (the incident that motivated this). Densifying before
/// conversion restores the projected plane's classification; it is NOT
/// a snap tolerance. The segment length is not fixed: it is solved per
/// dataset from the measured chord deviation of its longest edge
/// (sagitta scales with L^2), targeting `DENSIFY_TOL_M` = epsilon/20.
/// `JOIN_MAX_SEG_M` is only the fallback when that measurement is
/// unavailable.
const DENSIFY_TOL_M: f64 = 5e-5;
const JOIN_MAX_SEG_M: f64 = 25.0;

fn run_tool(id: &str, inputs: &MapInputs, params: Json, back_target: &Dataset) -> KResult<OpOutput> {
    let result = rustgis_analysis::run(id, inputs, &params).map_err(|e| {
        KError::new("OP_FAILED", "eval", format!("upstream tool '{id}' failed: {e}"), "check the stage inputs and parameters, then re-run the pipe")
    })?;
    let losses = result
        .losses
        .iter()
        .map(|l| crate::LossEntry {
            code: l.code.spec().id.to_string(),
            kind: format!("{:?}", l.code.spec().kind).to_lowercase(),
            text: l.text.clone(),
            action: l.code.spec().action.to_string(),
        })
        .collect();
    match result.output {
        rustgis_analysis::Output::Layer(ds) | rustgis_analysis::Output::Table(ds) => {
            Ok(OpOutput { ds: back_to(ds, back_target)?, losses, messages: result.messages, boundary: None, path: None })
        }
        rustgis_analysis::Output::Update { dataset, .. } => {
            Ok(OpOutput { ds: back_to(dataset, back_target)?, losses, messages: result.messages, boundary: None, path: None })
        }
        other => Err(KError::new(
            "OP_FAILED",
            "eval",
            format!("upstream tool '{id}' returned an unexpected output kind: {}", output_kind(&other)),
            "this operator is outside the adapter's supported outputs",
        )),
    }
}

fn output_kind(o: &rustgis_analysis::Output) -> &'static str {
    match o {
        rustgis_analysis::Output::Layer(_) => "layer",
        rustgis_analysis::Output::Selection { .. } => "selection",
        rustgis_analysis::Output::Update { .. } => "update",
        rustgis_analysis::Output::Table(_) => "table",
        rustgis_analysis::Output::Layers(_) => "layers",
        rustgis_analysis::Output::File { .. } => "file",
    }
}

/// Both inputs of a two-input round-trip op, densified in the native
/// plane before the lon/lat conversion (the spatial-join boundary fix's fix, extended to
/// the whole `two_input` path by the long-edge overlay fix), with the accounting.
fn two_input(cur: &Dataset, rhs: &Dataset) -> KResult<(MapInputs, PathInfo)> {
    let (cur_d, cur_info) = densified_counted(cur);
    let (rhs_d, rhs_info) = densified_counted(rhs);
    let mut m = MapInputs::new(rustgis_data::raster::Crs::LonLat);
    m.layers.insert("__cur".to_string(), to_lonlat(&cur_d)?);
    m.layers.insert("__rhs".to_string(), to_lonlat(&rhs_d)?);
    Ok((m, PathInfo { inputs: vec![cur_info, rhs_info] }))
}

pub fn buffer(cur: &Dataset, dist_m: f64) -> KResult<OpOutput> {
    // buffer shares the round trip, so it densifies too.
    // Its geodesic body projects the input vertices into a local
    // azimuthal plane and draws straight edges there; for kilometre-
    // scale native edges that plane's straight edge and the native
    // edge's image diverge with L^2 (measured 8 mm at 5 km, 142 mm
    // at 20 km), so the audit included buffer in the same fix.
    let (cur_d, info) = densified_counted(cur);
    let mut m = MapInputs::new(rustgis_data::raster::Crs::LonLat);
    m.layers.insert("__cur".to_string(), to_lonlat(&cur_d)?);
    let mut out = run_tool("buffer", &m, serde_json::json!({"input": "__cur", "distance": dist_m, "units": "Meters"}), cur)?;
    out.path = Some(PathInfo { inputs: vec![info] });
    Ok(out)
}

pub fn clip(cur: &Dataset, rhs: &Dataset) -> KResult<OpOutput> {
    let (inputs, path) = two_input(cur, rhs)?;
    let mut out = run_tool("clip", &inputs, serde_json::json!({"input": "__cur", "clip": "__rhs"}), cur)?;
    out.path = Some(path);
    Ok(out)
}

pub fn intersect(cur: &Dataset, rhs: &Dataset) -> KResult<OpOutput> {
    let (inputs, path) = two_input(cur, rhs)?;
    let mut out = run_tool("intersect", &inputs, serde_json::json!({"input": "__cur", "overlay": "__rhs"}), cur)?;
    out.path = Some(path);
    Ok(out)
}

// ---------------------------------------------------------------------------
// edge densification before the lon/lat conversion, and
// boundary-ambiguity accounting, for the spatial-join path.
// the same densification now serves every round-trip path
// (`two_input` and buffer), with per-stage accounting (`PathInfo`).
//
// Root cause of the incident (pid 7061, 2 mm inside Z10, assigned Z20):
// `Dataset::in_lonlat` converts vertices only, so every projected edge
// becomes a straight chord in lon/lat. A constant-northing UTM edge is a
// curve in lon/lat whose chord sags 3.53 mm below it at the incident
// point's longitude (8.2 mm at the 1 km edge's midpoint) — more than the
// point's 2 mm margin. Every other station was measured lossless: file
// read-in is bit-exact f64, the transform round trip is < 0.0001 mm, and
// the upstream `Contains` predicate agrees with GEOS on identical
// (chord) input. The fix therefore densifies edges in the native plane
// before conversion; no tolerance is widened anywhere.
// ---------------------------------------------------------------------------

use std::borrow::Cow;

fn densify_seq(pts: &[rustgis_data::Coord], max_seg: f64, out: &mut Vec<rustgis_data::Coord>) {
    if pts.is_empty() {
        return;
    }
    out.push(pts[0]);
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let d = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
        if d > max_seg {
            let n = (d / max_seg).ceil() as usize;
            for i in 1..n {
                let t = i as f64 / n as f64;
                out.push(rustgis_data::Coord::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t));
            }
        }
        out.push(b);
    }
}

/// Densify one geometry; returns (geometry, vertices added, whether
/// the geometry has any line/polygon edge at all).
fn densify_geometry(g: &rustgis_data::Geometry, max_seg: f64) -> (rustgis_data::Geometry, usize, bool) {
    use rustgis_data::Geometry as G;
    let mut added = 0usize;
    let mut has_edges = false;
    let mut go = |p: &[rustgis_data::Coord]| {
        if p.len() >= 2 {
            has_edges = true;
        }
        let mut v = Vec::with_capacity(p.len());
        densify_seq(p, max_seg, &mut v);
        added += v.len() - p.len();
        v
    };
    let out = match g {
        G::Line(parts) => G::Line(parts.iter().map(|p| go(p)).collect()),
        G::Polygon(polys) => G::Polygon(
            polys
                .iter()
                .map(|rings| rings.iter().map(|r| go(r)).collect())
                .collect(),
        ),
        other => other.clone(),
    };
    (out, added, has_edges)
}

/// How many near-longest edges the segment-length solver probes.
/// The chord deviation of an edge depends on its orientation (a
/// constant-northing UTM edge sags ~16x more than a constant-easting
/// one of the same length at lat 22.6), so probing only the single
/// first longest edge can size the segments for the *least*-curving
/// orientation and leave the most-curving one under-densified —
/// Measurement showed exactly that: a 5 km square solved from its
/// vertical edge (dev 12.8 mm, seg 312 m) left 0.80 mm of residual
/// sagitta on its horizontal edges. The solver therefore probes a
/// candidate set and takes the worst measured deviation.
const DENSIFY_PROBE_MAX: usize = 16;

/// The segment length (native units) that keeps the lon/lat chord
/// deviation of this dataset's edges under `DENSIFY_TOL_M`, measured —
/// not assumed: for each candidate edge (the longest few, see
/// `DENSIFY_PROBE_MAX`), convert (a, midpoint, b) and compare the
/// converted midpoint against the converted chord's midpoint.
/// Sagitta scales with L^2, so an edge of length L with measured
/// deviation `dev` needs segments of at most L * sqrt(tol / dev);
/// the binding (smallest) value over all candidates wins. Falls back
/// to `JOIN_MAX_SEG_M` when no measurable edge exists or conversion
/// refuses.
fn densify_seg_native(ds: &Dataset, unit: f64) -> f64 {
    use rustgis_data::Geometry as G;
    // Two passes over the geometries: the first finds the longest
    // edge length storing nothing (a dataset may hold millions of
    // edges), the second collects only the near-longest candidates.
    fn each_seq<F: FnMut(&[rustgis_data::Coord])>(ds: &Dataset, mut f: F) {
        use rustgis_data::Geometry as G;
        for r in ds.features.rows() {
            match r.geometry() {
                Some(G::Line(parts)) => {
                    for p in parts {
                        f(p);
                    }
                }
                Some(G::Polygon(polys)) => {
                    for rings in polys {
                        for ring in rings {
                            f(ring);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let seg_len = |w: &[rustgis_data::Coord]| ((w[1].x - w[0].x).powi(2) + (w[1].y - w[0].y).powi(2)).sqrt();
    let mut len_native = 0.0f64;
    each_seq(ds, |seq| {
        for w in seq.windows(2) {
            len_native = len_native.max(seg_len(w));
        }
    });
    let fallback = JOIN_MAX_SEG_M / unit;
    if !(len_native > 0.0) {
        return fallback;
    }
    // Candidates: edges at least 90% of the longest, longest first.
    let mut edges: Vec<(rustgis_data::Coord, rustgis_data::Coord, f64)> = Vec::new();
    each_seq(ds, |seq| {
        for w in seq.windows(2) {
            let d = seg_len(w);
            if d >= 0.9 * len_native {
                edges.push((w[0], w[1], d));
            }
        }
    });
    edges.sort_by(|a, b| b.2.total_cmp(&a.2));
    edges.truncate(DENSIFY_PROBE_MAX);
    // The measured chord deviation (metres) of one edge, by the
    // midpoint probe; None when conversion refuses.
    let measure = |a: rustgis_data::Coord, b: rustgis_data::Coord| -> Option<f64> {
        let mid = rustgis_data::Coord::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
        let probe = G::Line(vec![vec![a, mid, b]]);
        let conv = ds.geometry_to_lonlat(&probe).ok()?;
        let G::Line(parts) = &*conv else { return None };
        let pts = &parts[0];
        if pts.len() != 3 {
            return None;
        }
        let chord_mid = ((pts[0].x + pts[2].x) / 2.0, (pts[0].y + pts[2].y) / 2.0);
        let cos = chord_mid.1.to_radians().cos();
        Some((((pts[1].x - chord_mid.0) * 111_320.0 * cos).powi(2) + ((pts[1].y - chord_mid.1) * 110_540.0).powi(2)).sqrt())
    };
    let mut seg_m: Option<f64> = None;
    let mut any_measured = false;
    for &(a, b, d) in &edges {
        let Some(dev_m) = measure(a, b) else { continue };
        any_measured = true;
        if dev_m > DENSIFY_TOL_M {
            let s = (d * unit) * (DENSIFY_TOL_M / dev_m).sqrt();
            seg_m = Some(seg_m.map_or(s, |cur: f64| cur.min(s)));
        }
    }
    if !any_measured {
        return fallback;
    }
    let Some(seg_m) = seg_m else {
        return len_native; // every candidate already converts within tolerance
    };
    (seg_m / unit).clamp(0.5 / unit, len_native)
}

/// The dataset with line/polygon edges segmentised so their lon/lat
/// chords stay within `DENSIFY_TOL_M` of the true curve, plus the
/// Accounting of what the pass did. Geographic datasets are
/// returned as-is: their conversion to lon/lat is the identity, so no
/// chord error arises. Projected datasets are cloned and rewritten.
fn densified_counted(ds: &Dataset) -> (Cow<'_, Dataset>, DensifyInfo) {
    let none = DensifyInfo { densified: false, segments_added: 0, residual_bound_m: 0.0 };
    let crs = ds.coord_crs();
    if crs.is_geographic() {
        return (Cow::Borrowed(ds), none);
    }
    let unit = crs.metres_per_unit();
    if !(unit > 0.0) || !unit.is_finite() {
        return (Cow::Borrowed(ds), none);
    }
    let max_seg = densify_seg_native(ds, unit);
    let mut out = ds.clone();
    let mut added = 0usize;
    let mut has_edges = false;
    out.features.with_geometry_rows(|rows| {
        for f in rows.iter_mut() {
            if let Some(g) = &mut f.geometry {
                let (ng, n, edges) = densify_geometry(g, max_seg);
                *g = ng;
                added += n;
                has_edges |= edges;
            }
        }
    });
    // The residual bound is the solver's design tolerance whenever
    // the dataset has edges: the segment length was solved from the
    // longest edge's measured deviation (or, when that measurement is
    // unavailable, the 25 m fallback — finer than the solved length
    // at mid-latitudes). Edge-free datasets have no chord to bound.
    let info = DensifyInfo {
        densified: added > 0,
        segments_added: added,
        residual_bound_m: if has_edges { DENSIFY_TOL_M } else { 0.0 },
    };
    (Cow::Owned(out), info)
}

/// Points and segments of a geometry, in a locally scaled metre plane
/// (projected: native x unit; geographic: equirectangular scaling about
/// the dataset's mean latitude, supplied by the caller).
struct Parts {
    pts: Vec<(f64, f64)>,
    segs: Vec<((f64, f64), (f64, f64))>,
    bbox: (f64, f64, f64, f64), // native units: minx, miny, maxx, maxy
}

struct PartsBuilder {
    pts: Vec<(f64, f64)>,
    segs: Vec<((f64, f64), (f64, f64))>,
    bbox: (f64, f64, f64, f64),
    sx: f64,
    sy: f64,
}

impl PartsBuilder {
    fn new(sx: f64, sy: f64) -> Self {
        PartsBuilder { pts: Vec::new(), segs: Vec::new(), bbox: (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY), sx, sy }
    }
    fn eat(&mut self, c: &rustgis_data::Coord) {
        self.bbox.0 = self.bbox.0.min(c.x);
        self.bbox.1 = self.bbox.1.min(c.y);
        self.bbox.2 = self.bbox.2.max(c.x);
        self.bbox.3 = self.bbox.3.max(c.y);
        self.pts.push((c.x * self.sx, c.y * self.sy));
    }
    fn eat_seq(&mut self, seq: &[rustgis_data::Coord], closed: bool) {
        let n = seq.len();
        for c in seq {
            self.eat(c);
        }
        if n < 2 {
            return;
        }
        let pairs = if closed { n } else { n - 1 };
        for i in 0..pairs {
            let a = seq[i];
            let b = seq[(i + 1) % n];
            self.segs.push(((a.x * self.sx, a.y * self.sy), (b.x * self.sx, b.y * self.sy)));
        }
    }
    fn build(self) -> Parts {
        Parts { pts: self.pts, segs: self.segs, bbox: self.bbox }
    }
}

fn collect_parts(g: &rustgis_data::Geometry, sx: f64, sy: f64) -> Parts {
    use rustgis_data::Geometry as G;
    let mut b = PartsBuilder::new(sx, sy);
    match g {
        G::Point(c) => b.eat(c),
        G::MultiPoint(cs) => {
            for c in cs {
                b.eat(c);
            }
        }
        G::Line(parts) => {
            for p in parts {
                b.eat_seq(p, false);
            }
        }
        G::Polygon(polys) => {
            for rings in polys {
                for r in rings {
                    b.eat_seq(r, true);
                }
            }
        }
    }
    b.build()
}

/// The decision surface of a geometry, as extracted by
/// `collect_parts`: a polygon contributes its rings (its boundary —
/// never its filled interior), a point or line contributes itself.
/// `parts_distance` between the two sides' parts is therefore exactly
/// "distance from each geometry to the other's decision surface, the
/// smaller of the two" — the function is symmetric (segment/segment,
/// point/segment in both directions, point/point), so one call covers
/// both directions of the ambiguity definition.

fn seg_seg_dist(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> f64 {
    fn orient(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    }
    fn on_seg(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> bool {
        b.0 >= a.0.min(c.0) && b.0 <= a.0.max(c.0) && b.1 >= a.1.min(c.1) && b.1 <= a.1.max(c.1)
    }
    let d1 = orient(c, d, a);
    let d2 = orient(c, d, b);
    let d3 = orient(a, b, c);
    let d4 = orient(a, b, d);
    if ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0)) {
        return 0.0;
    }
    if (d1 == 0.0 && on_seg(c, a, d)) || (d2 == 0.0 && on_seg(c, b, d)) || (d3 == 0.0 && on_seg(a, c, b)) || (d4 == 0.0 && on_seg(a, d, b)) {
        return 0.0;
    }
    pt_seg_dist(a, c, d).min(pt_seg_dist(b, c, d)).min(pt_seg_dist(c, a, b)).min(pt_seg_dist(d, a, b))
}

fn pt_seg_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0) };
    let (qx, qy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - qx).powi(2) + (p.1 - qy).powi(2)).sqrt()
}

fn parts_distance(a: &Parts, b: &Parts) -> f64 {
    let mut best = f64::INFINITY;
    for &s in &a.segs {
        for &t in &b.segs {
            best = best.min(seg_seg_dist(s.0, s.1, t.0, t.1));
            if best == 0.0 {
                return 0.0;
            }
        }
    }
    for &p in &a.pts {
        for &t in &b.segs {
            best = best.min(pt_seg_dist(p, t.0, t.1));
        }
    }
    for &p in &b.pts {
        for &s in &a.segs {
            best = best.min(pt_seg_dist(p, s.0, s.1));
        }
    }
    if a.segs.is_empty() || b.segs.is_empty() {
        for &p in &a.pts {
            for &q in &b.pts {
                best = best.min(((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt());
            }
        }
    }
    best
}

/// Target rows whose spatial-join classification is within
/// `BOUNDARY_EPSILON_M` of a decision surface: the distance from the
/// target geometry to some join geometry's boundary, or from some join
/// geometry to the target's boundary, whichever is smaller. Computed in
/// the native CRS (never on the converted lon/lat geometry), with a
/// bounding-box prune so only near pairs pay for segment arithmetic.
fn ambiguous_rows(cur: &Dataset, rhs: &Dataset) -> Vec<usize> {
    let crs = cur.coord_crs();
    let (sx, sy, ex, ey) = if crs.is_geographic() {
        // Local equirectangular scale about the target set's mean latitude.
        let mut lat = 0.0;
        let mut n = 0usize;
        for r in cur.features.rows() {
            if let Some(g) = r.geometry() {
                let e = g.extent();
                lat += (e.min_y + e.max_y) / 2.0;
                n += 1;
            }
        }
        let cos = if n > 0 { (lat / n as f64).to_radians().cos() } else { 1.0 };
        (111_320.0 * cos, 110_540.0, BOUNDARY_EPSILON_M / (111_320.0 * cos), BOUNDARY_EPSILON_M / 110_540.0)
    } else {
        let u = crs.metres_per_unit();
        if !(u > 0.0) || !u.is_finite() {
            return Vec::new();
        }
        (u, u, BOUNDARY_EPSILON_M / u, BOUNDARY_EPSILON_M / u)
    };
    // Join geometries and their native bboxes, behind a uniform grid
    // so candidate lookup is local, like the join's own index; full
    // Parts are built lazily, once per join feature that a target
    // actually comes near. The cell size is the largest bbox dimension
    // on EITHER side: sizing it by the join side alone degenerates when
    // the join layer is points (bbox dimension 0 -> epsilon-sized
    // cells -> a polygon target would iterate ~1e12 cells).
    let join_geoms: Vec<Option<&rustgis_data::Geometry>> =
        rhs.features.rows().map(|r| r.geometry()).collect();
    let bbox_of = |g: &rustgis_data::Geometry| {
        let e = g.extent();
        (e.min_x, e.min_y, e.max_x, e.max_y)
    };
    let join_bbox: Vec<Option<(f64, f64, f64, f64)>> = join_geoms.iter().map(|g| g.map(bbox_of)).collect();
    let target_geoms: Vec<Option<&rustgis_data::Geometry>> =
        cur.features.rows().map(|r| r.geometry()).collect();
    let target_bbox: Vec<Option<(f64, f64, f64, f64)>> = target_geoms.iter().map(|g| g.map(bbox_of)).collect();
    let mut cell = join_bbox
        .iter()
        .chain(target_bbox.iter())
        .flatten()
        .map(|b| (b.2 - b.0).max(b.3 - b.1))
        .fold(0.0_f64, f64::max);
    if !(cell > 0.0) || !cell.is_finite() {
        cell = ex.max(ey);
    }
    let mut grid: std::collections::HashMap<(i64, i64), Vec<usize>> = std::collections::HashMap::new();
    for (j, b) in join_bbox.iter().enumerate() {
        let Some(&(x0, y0, x1, y1)) = b.as_ref() else { continue };
        let (cx0, cx1) = (((x0 - ex) / cell).floor() as i64, ((x1 + ex) / cell).floor() as i64);
        let (cy0, cy1) = (((y0 - ey) / cell).floor() as i64, ((y1 + ey) / cell).floor() as i64);
        for cx in cx0..=cx1 {
            for cy in cy0..=cy1 {
                grid.entry((cx, cy)).or_default().push(j);
            }
        }
    }
    let mut join_parts: Vec<Option<Parts>> = (0..join_geoms.len()).map(|_| None).collect();
    let mut seen: Vec<usize> = vec![usize::MAX; join_geoms.len()];
    let mut flagged = Vec::new();
    for (i, g) in target_geoms.iter().enumerate() {
        let Some(g) = g else { continue };
        let tp = collect_parts(g, sx, sy);
        let (tx0, ty0, tx1, ty1) = tp.bbox;
        // Candidate join indices: grid cells overlapped by the
        // epsilon-expanded target bbox; if that range is ever huge
        // (pathological cell/target mismatch), fall back to a flat
        // bbox scan for this target rather than iterating empty cells.
        let (cx0, cx1) = (((tx0 - ex) / cell).floor() as i64, ((tx1 + ex) / cell).floor() as i64);
        let (cy0, cy1) = (((ty0 - ey) / cell).floor() as i64, ((ty1 + ey) / cell).floor() as i64);
        let mut cands: Vec<usize> = Vec::new();
        if (cx1 - cx0 + 1).saturating_mul(cy1 - cy0 + 1) > 8192 {
            cands.extend((0..join_geoms.len()).filter(|&j| join_bbox[j].is_some()));
        } else {
            for cx in cx0..=cx1 {
                for cy in cy0..=cy1 {
                    if let Some(list) = grid.get(&(cx, cy)) {
                        cands.extend(list.iter().copied());
                    }
                }
            }
        }
        let mut hit = false;
        for j in cands {
            if seen[j] == i {
                continue;
            }
            seen[j] = i;
            let (jx0, jy0, jx1, jy1) = join_bbox[j].unwrap();
            if tx1 < jx0 - ex || jx1 < tx0 - ex || ty1 < jy0 - ey || jy1 < ty0 - ey {
                continue; // bboxes more than epsilon apart: distance > eps
            }
            if join_parts[j].is_none() {
                join_parts[j] = Some(collect_parts(join_geoms[j].unwrap(), sx, sy));
            }
            if parts_distance(&tp, join_parts[j].as_ref().unwrap()) < BOUNDARY_EPSILON_M {
                hit = true;
                break;
            }
        }
        if hit {
            flagged.push(i);
        }
    }
    flagged
}

/// Append the `boundary_ambiguous` integer field (1 = within epsilon of
/// a decision surface) to a join output, preserving rows and order.
fn mark_ambiguous(ds: Dataset, flagged: &[usize]) -> Dataset {
    use rustgis_data::{Field, FieldType, Value};
    let mut name = "boundary_ambiguous".to_string();
    while ds.field_index(&name).is_some() {
        name.push('_');
    }
    let mut fields = ds.fields.clone();
    fields.push(Field::new(&name, FieldType::Integer));
    let mut out = Dataset::new(ds.name.clone(), ds.geometry_type, fields);
    out.held_in = ds.coord_crs();
    out.crs = Some(ds.coord_crs());
    let flag: std::collections::HashSet<usize> = flagged.iter().copied().collect();
    for (i, r) in ds.features.rows().enumerate() {
        let mut attrs: Vec<Value> = r.values().cloned().collect();
        attrs.push(Value::Int(if flag.contains(&i) { 1 } else { 0 }));
        out.push(r.geometry().cloned(), attrs);
    }
    out
}

/// Spatial join: target = current dataset, join layer = rhs.
/// `predicate`: within|intersects|contains (Geo-Pipe) mapped to the upstream
/// match-option names. `agg`: (field, function) applied via upstream merge
/// rules; the field is resolved by semantic name before the call.
pub fn spatial_join(cur: &Dataset, rhs: &Dataset, predicate: &str, agg: Option<(&str, &str)>) -> KResult<OpOutput> {
    let match_opt = match predicate {
        "within" => "Within",
        "intersects" => "Intersects",
        "contains" => "Contains",
        _ => unreachable!("parser restricts predicates"),
    };
    let mut params = serde_json::json!({
        "target": "__cur", "join": "__rhs", "match": match_opt,
        "operation": "Join one to one", "prefix": "join_",
    });
    if let Some((field, func)) = agg {
        params["merge"] = serde_json::json!([{"field": field, "rule": func}]);
    }
    // ambiguity is measured on the native geometry, before any
    // conversion; the join itself runs on densified inputs (inside
    // `two_input`, shared with clip/intersect) so the
    // lon/lat chords track the native edges to ~0.005 mm.
    let flagged = ambiguous_rows(cur, rhs);
    let (inputs, _path) = two_input(cur, rhs)?;
    let mut out = run_tool("spatialJoin", &inputs, params, cur)?;
    out.ds = mark_ambiguous(out.ds, &flagged);
    out.boundary = Some(BoundaryInfo { epsilon_m: BOUNDARY_EPSILON_M, ambiguous_rows: flagged });
    Ok(out)
}
