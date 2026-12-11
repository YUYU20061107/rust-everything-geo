//! The verify gates (design summary §4.1): the vector gates — CRS
//! consistency, topology, area/units — and returns an explicit three-state
//! `not_supported` for the raster gates (nodata / resample / extent) instead
//! of pretending to check them. Every judgement is made on the read-back
//! output geometry, never on the operator's self-report.

use crate::error::{KError, KResult};
use crate::geomutil;
use rustgis_data::Dataset;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct GateOutcome {
    pub gate: String,
    /// "passed" | "failed" | "not_supported"
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub detail: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct VerifyReport {
    pub passed: Vec<String>,
    pub failed: Vec<GateOutcome>,
    pub not_supported: Vec<String>,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.failed.is_empty()
    }
    pub fn first_error(&self) -> Option<KError> {
        self.failed.first().map(|f| {
            KError::new(
                f.code.as_deref().unwrap_or("VERIFY_FAILED"),
                &f.gate,
                f.detail.clone(),
                "inspect the output, fix the pipe or the input data, then re-run; the failed result was not registered",
            )
        })
    }
}

pub const VECTOR_GATES: [&str; 3] = ["crs", "topology", "units"];
pub const RASTER_GATES: [&str; 3] = ["nodata", "resample", "extent"];

/// CRS gate: the dataset's own CRS must equal the expected EPSG (when one is
/// declared), and must be declared at all.
pub fn gate_crs(ds: &Dataset, expected_epsg: Option<u16>) -> GateOutcome {
    let epsg = ds.coord_crs().epsg();
    if epsg == 0 {
        return GateOutcome {
            gate: "crs".into(),
            status: "failed".into(),
            code: Some("CRS_UNDECLARED".into()),
            detail: "dataset carries a custom CRS with no EPSG code; the kernel cannot verify it".into(),
        };
    }
    if let Some(exp) = expected_epsg {
        if exp != epsg {
            return GateOutcome {
                gate: "crs".into(),
                status: "failed".into(),
                code: Some("CRS_MISMATCH".into()),
                detail: format!("dataset CRS is EPSG:{epsg}, declared/expected EPSG:{exp}"),
            };
        }
    }
    GateOutcome {
        gate: "crs".into(),
        status: "passed".into(),
        code: None,
        detail: format!("crs EPSG:{epsg} consistent"),
    }
}

/// Cross-dataset CRS gate, run before any binary operator.
pub fn check_pair_crs(a: &Dataset, b: &Dataset, op: &str) -> KResult<()> {
    let (ea, eb) = (a.coord_crs().epsg(), b.coord_crs().epsg());
    if ea == 0 || eb == 0 {
        return Err(KError::new(
            "CRS_UNDECLARED",
            "crs",
            format!("{op}: an input has a custom CRS with no EPSG code (left {ea}, right {eb})"),
            "re-export the input with an EPSG-coded CRS, then re-inspect",
        ));
    }
    if ea != eb {
        return Err(KError::new(
            "CRS_MISMATCH",
            "crs",
            format!("{op}: left input is EPSG:{ea}, right input is EPSG:{eb}; refusing to mix coordinate systems silently"),
            "reproject one input to the other's CRS or replace the mismatched input",
        ));
    }
    Ok(())
}

/// Topology gate: every polygon feature must be geometrically valid.
pub fn gate_topology(ds: &Dataset) -> GateOutcome {
    let mut bad = 0usize;
    let mut first = String::new();
    let mut unchecked = 0usize;
    for row in ds.features.rows() {
        if let Some(g) = row.geometry() {
            let (problems, u) = geomutil::geometry_problems(g);
            unchecked += u;
            if !problems.is_empty() {
                bad += 1;
                if first.is_empty() {
                    first = format!("feature id {}: {}", row.id(), problems[0]);
                }
            }
        }
    }
    if bad > 0 {
        return GateOutcome {
            gate: "topology".into(),
            status: "failed".into(),
            code: Some("GEOM_INVALID".into()),
            detail: format!("{bad} feature(s) invalid; first: {first}"),
        };
    }
    GateOutcome {
        gate: "topology".into(),
        status: "passed".into(),
        code: None,
        detail: format!(
            "all {} feature(s) valid{}",
            ds.features.len(),
            if unchecked > 0 { format!("; {unchecked} ring(s) above the size guard were not self-intersection-checked") } else { String::new() }
        ),
    }
}

/// Area/units gate context: what the operator is allowed to do to the area.
#[derive(Clone, Copy, PartialEq)]
pub enum AreaRule {
    /// Output area must be >= input area (buffer with positive distance).
    Grow,
    /// Output area must be <= each input's area (clip / intersect).
    Shrink,
    /// No area relation (spatial join keeps target geometry).
    Any,
}

/// Area/units gate: areas are recomputed in square metres (geodesic for
/// geographic CRS, plane for projected). A degree-coordinate dataset whose
/// "area" was computed as planar degree squares would surface here as a
/// wild mismatch against the per-operator rule; the kernel's own area path
/// never does that, and this gate re-checks the relation on read-back data.
pub fn gate_area_units(out: &Dataset, rule: AreaRule, in_area_m2: Option<f64>, rhs_area_m2: Option<f64>) -> GateOutcome {
    let out_area = geomutil::dataset_area_m2(out);
    let (Some(out_a), Some(in_a)) = (out_area, in_area_m2) else {
        return GateOutcome {
            gate: "units".into(),
            status: "failed".into(),
            code: Some("UNIT_MISMATCH".into()),
            detail: "area could not be recomputed in square metres from the output geometry".into(),
        };
    };
    let tol = 0.001; // 0.1% conservation tolerance (design summary §4.1)
    // Shrink bounds the output by the *input* total only: several input
    // features may each overlap the same rhs, so the output total can
    // legitimately exceed the rhs total (a clip test caught the naive
    // min-bound on exactly that). The rhs bound is enforced per output
    // feature by `gate_feature_within_rhs`.
    let violates = match rule {
        AreaRule::Grow => out_a < in_a * (1.0 - tol) && in_a > 0.0,
        AreaRule::Shrink => out_a > in_a * (1.0 + tol),
        AreaRule::Any => false,
    };
    if violates {
        return GateOutcome {
            gate: "units".into(),
            status: "failed".into(),
            code: Some("AREA_NOT_CONSERVED".into()),
            detail: format!(
                "output area {out_a:.3} m2 violates the operator's area rule against input {in_a:.3} m2{}",
                rhs_area_m2.map(|r| format!(" / rhs {r:.3} m2")).unwrap_or_default()
            ),
        };
    }
    // Fragment guard for overlay results: feature count explosion.
    GateOutcome {
        gate: "units".into(),
        status: "passed".into(),
        code: None,
        detail: format!("area recomputed in m2: in {in_a:.3} -> out {out_a:.3}"),
    }
}

/// Fragment guard (design summary §4.1 topology gate, second half): an overlay result
/// with an implausible feature-count explosion is a failure, not a product.
pub fn gate_fragments(out: &Dataset, in_count: usize, rhs_count: usize) -> GateOutcome {
    let n = out.features.len();
    let bound = in_count.saturating_mul(rhs_count.max(1)).saturating_add(in_count);
    if n > bound {
        return GateOutcome {
            gate: "topology".into(),
            status: "failed".into(),
            code: Some("TOPOLOGY_FRAGMENT".into()),
            detail: format!("output has {n} features, above the fragment bound {bound} (in {in_count} x rhs {rhs_count})"),
        };
    }
    GateOutcome {
        gate: "topology".into(),
        status: "passed".into(),
        code: None,
        detail: format!("feature count {n} within fragment bound {bound}"),
    }
}

/// Per-feature rhs bound for overlay operators: every clip/intersect piece
/// lies inside one rhs feature, hence inside the rhs total area. (The total
/// may exceed the rhs total — see `gate_area_units` — a single piece may
/// not.)
pub fn gate_feature_within_rhs(out: &Dataset, rhs_area_m2: f64) -> GateOutcome {
    let tol = 0.001;
    let mut max = 0.0f64;
    for row in out.features.rows() {
        if let Some(g) = row.geometry() {
            if let Some(a) = geomutil::geometry_area_m2(out, g) {
                max = max.max(a);
            }
        }
    }
    if max > rhs_area_m2 * (1.0 + tol) {
        return GateOutcome {
            gate: "units".into(),
            status: "failed".into(),
            code: Some("AREA_NOT_CONSERVED".into()),
            detail: format!("largest output feature {max:.3} m2 exceeds the rhs layer total {rhs_area_m2:.3} m2"),
        };
    }
    GateOutcome {
        gate: "units".into(),
        status: "passed".into(),
        code: None,
        detail: format!("largest output feature {max:.3} m2 within rhs total {rhs_area_m2:.3} m2"),
    }
}

/// Run a named set of gates over a dataset (the standalone `verify` tool).
/// Raster gates are honestly reported as not_supported for vector datasets.
pub fn run_gates(ds: &Dataset, gates: Option<&[String]>, expected_epsg: Option<u16>) -> VerifyReport {
    let want = |g: &str| gates.is_none_or(|list| list.iter().any(|x| x == g));
    let mut rep = VerifyReport::default();
    let mut push = |o: GateOutcome| {
        match o.status.as_str() {
            "passed" => rep.passed.push(o.gate.clone()),
            "failed" => rep.failed.push(o),
            _ => rep.not_supported.push(o.gate.clone()),
        }
    };
    if want("crs") {
        push(gate_crs(ds, expected_epsg));
    }
    if want("topology") {
        push(gate_topology(ds));
    }
    if want("units") {
        // Standalone: only recompute sanity (finite, non-negative).
        let area = geomutil::dataset_area_m2(ds);
        push(match area {
            Some(a) if a.is_finite() && a >= 0.0 => GateOutcome {
                gate: "units".into(),
                status: "passed".into(),
                code: None,
                detail: format!("total area recomputed as {a:.3} m2"),
            },
            _ => GateOutcome {
                gate: "units".into(),
                status: "failed".into(),
                code: Some("UNIT_MISMATCH".into()),
                detail: "total area could not be recomputed in square metres".into(),
            },
        });
    }
    for g in RASTER_GATES {
        if want(g) {
            rep.not_supported.push(g.to_string());
        }
    }
    rep
}
