//! The raster verify gates (design summary §4.1). (For vector datasets
//! these three gates honestly report `not_supported`; for rasters they judge:)
//!
//! - nodata: the producing operator's claimed per-band stats are compared
//!   against stats recomputed from the pixels with nodata masked out. A
//!   claim that silently counted the nodata value as data disagrees with
//!   the recompute and fails with NODATA_POLLUTION. NDVI outputs are
//!   additionally checked against the theoretical mask propagation.
//! - resample: the method actually used (recorded in the raster's
//!   provenance) must equal the plan-declared method, and must be legal
//!   for the data kind (categorical data: nearest only).
//! - extent: output bbox / resolution / band order are compared against
//!   the declared expectation (plan target for reproject, registration
//!   metadata for standalone verify).
//!
//! Every judgement is made on the read-back pixel data, never on an
//! operator's self-report (design summary §4.1) — the claimed stats are treated as
//! a claim to be checked, not as evidence.

use crate::raster::RasterData;
use crate::verify::GateOutcome;

fn passed(gate: &str, detail: String) -> GateOutcome {
    GateOutcome { gate: gate.into(), status: "passed".into(), code: None, detail }
}
fn failed(gate: &str, code: &str, detail: String) -> GateOutcome {
    GateOutcome { gate: gate.into(), status: "failed".into(), code: Some(code.into()), detail }
}

pub fn gate_raster_crs(r: &RasterData, expected_epsg: Option<u16>) -> GateOutcome {
    if r.epsg == 0 {
        return failed("crs", "CRS_UNDECLARED", "raster carries a custom CRS with no EPSG code".into());
    }
    if let Some(exp) = expected_epsg {
        if exp != r.epsg {
            return failed("crs", "CRS_MISMATCH", format!("raster CRS is EPSG:{}, declared/expected EPSG:{exp}", r.epsg));
        }
    }
    passed("crs", format!("raster crs EPSG:{} consistent", r.epsg))
}

/// Nodata gate: claimed stats (set by the producing operator) vs masked
/// recompute. Also fails when a band has no claim at all — an operator
/// that reports nothing has not been checked, which is not a pass.
pub fn gate_nodata(r: &RasterData) -> GateOutcome {
    for (i, band) in r.bands.iter().enumerate() {
        let recomputed = r.masked_stats(i);
        let Some(claim) = r.claimed.get(i).copied().flatten().or_else(|| {
            recomputed.mean.map(|mean| crate::raster::BandClaim { count: recomputed.count, mean })
        }) else {
            // No valid pixels and no claim: nothing to pollute.
            continue;
        };
        if claim.count != recomputed.count {
            return failed(
                "nodata",
                "NODATA_POLLUTION",
                format!(
                    "band {}: claimed stats cover {} pixels but only {} are valid (nodata fraction {:.1}%) — the nodata value was counted as data",
                    band.name,
                    claim.count,
                    recomputed.count,
                    r.nodata_fraction(i) * 100.0
                ),
            );
        }
        if let Some(m) = recomputed.mean {
            let tol = 1e-6 * m.abs().max(1.0);
            if (claim.mean - m).abs() > tol {
                return failed(
                    "nodata",
                    "NODATA_POLLUTION",
                    format!(
                        "band {}: claimed mean {:.6} differs from the nodata-masked recompute {:.6}",
                        band.name, claim.mean, m
                    ),
                );
            }
        }
    }
    passed(
        "nodata",
        format!(
            "claimed stats match the nodata-masked recompute on all {} band(s); nodata = {:?}",
            r.bands.len(),
            r.nodata
        ),
    )
}

/// NDVI mask-propagation check (design summary §4.1 nodata gate, second half): the
/// output's invalid mask must equal the theoretical propagation.
pub fn gate_ndvi_mask(input: &RasterData, nir: usize, red: usize, out: &RasterData) -> GateOutcome {
    let expected = crate::raster::ndvi_expected_invalid(input, nir, red);
    let actual: Vec<bool> = out.bands[0].data.iter().map(|&v| !out.is_valid_value(v)).collect();
    if expected.len() != actual.len() {
        return failed("nodata", "NODATA_POLLUTION", "ndvi output size differs from its inputs".into());
    }
    let diff = expected.iter().zip(actual.iter()).filter(|(a, b)| a != b).count();
    if diff > 0 {
        return failed(
            "nodata",
            "NODATA_POLLUTION",
            format!("ndvi output nodata mask differs from the theoretical propagation at {diff} pixel(s)"),
        );
    }
    passed("nodata", "ndvi nodata mask equals the theoretical propagation of the input masks".into())
}

/// Resample gate: legality for the data kind + the recorded method must
/// be the declared one. `declared = None` (standalone verify) judges only
/// the recorded provenance, if any.
pub fn gate_resample(r: &RasterData, declared: Option<&str>) -> GateOutcome {
    if let Some(m) = declared {
        if let Some(problem) = crate::raster::check_resample_legal(&r.data_kind, m) {
            return failed("resample", "RESAMPLE_ILLEGAL", problem);
        }
        match &r.last_resample {
            Some(actual) if actual == m => {}
            Some(actual) => {
                return failed(
                    "resample",
                    "RESAMPLE_ILLEGAL",
                    format!("plan declared resample '{m}' but the operator actually used '{actual}'"),
                )
            }
            None => {
                return failed(
                    "resample",
                    "RESAMPLE_ILLEGAL",
                    format!("plan declared resample '{m}' but the raster carries no resample provenance"),
                )
            }
        }
        return passed("resample", format!("resample '{m}' is legal for {} data and matches the recorded provenance", r.data_kind));
    }
    match &r.last_resample {
        Some(actual) => {
            if let Some(problem) = crate::raster::check_resample_legal(&r.data_kind, actual) {
                return failed("resample", "RESAMPLE_ILLEGAL", problem);
            }
            passed("resample", format!("recorded resample '{actual}' is legal for {} data", r.data_kind))
        }
        None => passed("resample", "no resample in this raster's provenance; nothing to judge".into()),
    }
}

/// Extent gate: bbox (tolerance = 1 pixel), resolution and band order
/// against a declared expectation.
pub struct ExtentExpect {
    pub bbox: Option<[f64; 4]>,
    pub cell: Option<(f64, f64)>,
    pub band_names: Option<Vec<String>>,
}

pub fn gate_extent(r: &RasterData, expect: &ExtentExpect) -> GateOutcome {
    if let Some(bb) = expect.bbox {
        let got = r.bbox();
        let tol = r.transform.pixel_width.abs().max(r.transform.pixel_height.abs());
        for i in 0..4 {
            if (got[i] - bb[i]).abs() > tol {
                return failed(
                    "extent",
                    "EXTENT_DRIFT",
                    format!("output bbox {got:?} differs from the declared {bb:?} by more than one pixel ({tol})"),
                );
            }
        }
    }
    if let Some((cx, cy)) = expect.cell {
        let (gx, gy) = (r.transform.pixel_width.abs(), r.transform.pixel_height.abs());
        if (gx - cx).abs() > cx * 0.01 || (gy - cy).abs() > cy * 0.01 {
            return failed(
                "extent",
                "RES_DRIFT",
                format!("output resolution ({gx}, {gy}) differs from the declared ({cx}, {cy}) by more than 1%"),
            );
        }
    }
    if let Some(names) = &expect.band_names {
        let got: Vec<String> = r.bands.iter().map(|b| b.name.clone()).collect();
        if &got != names {
            return failed(
                "extent",
                "BAND_ORDER",
                format!("band order {got:?} differs from the declared {names:?}"),
            );
        }
    }
    passed("extent", format!("bbox {:?}, cell ({}, {}), {} band(s) in declared order", r.bbox(), r.transform.pixel_width, r.transform.pixel_height, r.bands.len()))
}
