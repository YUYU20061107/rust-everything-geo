//! Raster data model and operators (design summary §3/§4/§5).
//!
//! The kernel's own raster representation: bands are addressed by semantic
//! name only (never by bare index at the Geo-Pipe surface), every band's
//! statistics are (re)computed by the kernel with nodata masked out, and
//! the producing operator's *claimed* stats are kept separately so the
//! nodata gate can catch an operator whose stats silently included the
//! nodata value (design summary §4.1).
//!
//! Reuse vs self-implementation (design summary §1 L1):
//! - GeoTIFF read/write go through the pinned upstream `rustgis-data`
//!   raster module (`read_path`, `geotiff::write_all`).
//! - zonal_stats calls the upstream `rustgis-analysis` `zonal_statistics`
//!   body per zone (it already excludes nodata/NaN cells).
//! - reproject is self-implemented: the upstream warp hard-wires the
//!   terrio transformer, which would silently use terrio for CRS codes
//!   the conformance set (design summary §5) has NOT verified. The proj-fallback rule needs a
//!   pluggable transformer (terrio | external PROJ), so the warp here
//!   takes a `Transformer` backend. Sampling (nearest/bilinear/cubic with
//!   nodata-aware weight renormalisation) is implemented here.
//! - clip (mask by polygon) and ndvi are self-implemented (small, and the
//!   nodata propagation rules are spec-critical).

use crate::error::{selector_ambiguous, selector_not_found, KError, KResult};
use rustgis_data::raster::{GeoTransform, Raster};
use serde::Serialize;
use std::io::Write as _;

#[derive(Clone, Debug)]
pub struct BandData {
    pub name: String,
    pub data: Vec<f32>,
}

/// Per-band statistics as claimed by whatever produced this raster.
/// The nodata gate recomputes masked stats from the pixels and compares.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct BandClaim {
    pub count: u64,
    pub mean: f64,
}

#[derive(Clone, Debug)]
pub struct RasterData {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub bands: Vec<BandData>,
    pub transform: GeoTransform,
    pub epsg: u16,
    pub nodata: Option<f64>,
    /// "continuous" | "categorical" — drives the resample legality gate.
    pub data_kind: String,
    /// Source dtype label ("UInt16", "Float32", ...).
    pub data_type: String,
    pub claimed: Vec<Option<BandClaim>>,
    /// Resampling method of the last reproject that produced this raster.
    pub last_resample: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MaskedStats {
    pub count: u64,
    pub sum: f64,
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl RasterData {
    pub fn is_valid_value(&self, v: f32) -> bool {
        v.is_finite() && self.nodata.is_none_or(|nd| (v as f64) != nd)
    }

    pub fn band_index(&self, name: &str) -> KResult<usize> {
        let hits: Vec<usize> = self
            .bands
            .iter()
            .enumerate()
            .filter(|(_, b)| b.name.eq_ignore_ascii_case(name))
            .map(|(i, _)| i)
            .collect();
        match hits.len() {
            0 => Err(selector_not_found("band", name)),
            1 => Ok(hits[0]),
            n => Err(selector_ambiguous("band", name, n)),
        }
    }

    pub fn masked_stats(&self, band: usize) -> MaskedStats {
        let mut s = MaskedStats::default();
        for &v in &self.bands[band].data {
            if self.is_valid_value(v) {
                s.count += 1;
                s.sum += v as f64;
                s.min = Some(s.min.map_or(v as f64, |m: f64| m.min(v as f64)));
                s.max = Some(s.max.map_or(v as f64, |m: f64| m.max(v as f64)));
            }
        }
        s.mean = if s.count > 0 { Some(s.sum / s.count as f64) } else { None };
        s
    }

    /// Stats computed *including* the nodata value as if it were data —
    /// what a careless operator would claim. Used by tests to build a
    /// polluted raster; the nodata gate must reject it.
    pub fn unmasked_stats(&self, band: usize) -> MaskedStats {
        let mut s = MaskedStats::default();
        for &v in &self.bands[band].data {
            if v.is_finite() {
                s.count += 1;
                s.sum += v as f64;
            }
        }
        s.mean = if s.count > 0 { Some(s.sum / s.count as f64) } else { None };
        s
    }

    pub fn refresh_claimed(&mut self) {
        self.claimed = (0..self.bands.len())
            .map(|i| {
                let s = self.masked_stats(i);
                s.mean.map(|mean| BandClaim { count: s.count, mean })
            })
            .collect();
    }

    pub fn nodata_fraction(&self, band: usize) -> f64 {
        let total = self.bands[band].data.len();
        if total == 0 {
            return 0.0;
        }
        let bad = self.bands[band].data.iter().filter(|&&v| !self.is_valid_value(v)).count();
        bad as f64 / total as f64
    }

    pub fn bbox(&self) -> [f64; 4] {
        let t = &self.transform;
        let (x0, y0) = (t.origin_x, t.origin_y);
        let (x1, y1) = (
            t.origin_x + t.pixel_width * self.width as f64,
            t.origin_y + t.pixel_height * self.height as f64,
        );
        [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
    }

    pub fn fingerprint(&self) -> String {
        use sha2::Digest as _;
        let mut h = sha2::Sha256::new();
        h.update(format!("{}x{}@{}:{:?}:", self.width, self.height, self.epsg, self.nodata).as_bytes());
        for b in &self.bands {
            h.update(b.name.as_bytes());
            for v in &b.data {
                h.update(v.to_le_bytes());
            }
        }
        let d = h.finalize();
        let mut s = String::from("sha256:");
        for b in d {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }

    // ---------- upstream conversion ----------

    pub fn from_upstream(r: &Raster) -> RasterData {
        let bands: Vec<BandData> = r
            .bands
            .iter()
            .map(|b| BandData { name: b.name.clone(), data: b.data.clone() })
            .collect();
        let categorical = r.bands.iter().any(|b| !b.classes.is_empty());
        let mut out = RasterData {
            name: r.name.clone(),
            width: r.width,
            height: r.height,
            bands,
            transform: r.transform,
            epsg: r.crs.epsg(),
            nodata: r.nodata,
            data_kind: if categorical { "categorical".into() } else { "continuous".into() },
            data_type: r.data_type.clone(),
            claimed: Vec::new(),
            last_resample: None,
        };
        out.refresh_claimed();
        out
    }

    pub fn to_upstream(&self) -> KResult<Raster> {
        let crs = crs_of(self.epsg);
        let mut r = Raster::new(
            self.name.clone(),
            self.width,
            self.height,
            self.bands.iter().map(|b| b.data.clone()).collect(),
            self.transform,
            crs,
            self.nodata,
            rustgis_data::raster::ColorHint::Gray,
            self.data_type.clone(),
        )
        .map_err(|e| KError::new("RASTER_BUILD_FAILED", "raster", format!("cannot build upstream raster: {e}"), "check the raster grid and CRS"))?;
        for (i, b) in self.bands.iter().enumerate() {
            if let Some(ub) = r.bands.get_mut(i) {
                ub.name = b.name.clone();
            }
        }
        Ok(r)
    }
}

pub fn crs_of(epsg: u16) -> rustgis_data::raster::Crs {
    match epsg {
        4326 => rustgis_data::raster::Crs::LonLat,
        3857 => rustgis_data::raster::Crs::WebMercator,
        other => rustgis_data::raster::Crs::Epsg(other),
    }
}

/// Known spectral roles of Sentinel-2-style band names (design summary §3.2/§4.1
/// band-order gate). Unknown names carry no role and are not role-checked.
pub fn band_role(name: &str) -> Option<&'static str> {
    match name.to_ascii_uppercase().as_str() {
        "B02" | "BLUE" => Some("blue"),
        "B03" | "GREEN" => Some("green"),
        "B04" | "RED" => Some("red"),
        "B05" | "B06" | "B07" | "REDEDGE" => Some("rededge"),
        "B08" | "B8A" | "NIR" => Some("nir"),
        "B11" | "SWIR1" => Some("swir"),
        "B12" | "SWIR2" => Some("swir"),
        "NDVI" => Some("ndvi"),
        _ => None,
    }
}

// ------------------------- coordinate transforms -------------------------

/// A pluggable coordinate transformer for one (src, dst) EPSG pair.
/// `Terrio` is the in-process pure-Rust path; `FallbackProj` is the proj-fallback
/// downgrade channel: an external PROJ-equivalent process (the shipped
/// pyproj script — pyproj *is* the PROJ binding) speaking JSON over stdio,
/// configured via the GIS_KERNEL_PROJ_FALLBACK env var. The kernel never
/// silently substitutes one for the other; the choice is made by the CRS
/// gate logic in kernel.rs and recorded in the evidence envelope.
pub enum Transformer {
    Terrio(terrio_crs::Transformer),
    FallbackProj { cmd: Vec<String>, src: u16, dst: u16 },
}

impl Transformer {
    pub fn terrio(src: u16, dst: u16) -> KResult<Transformer> {
        let s = terrio_crs::SpatialRef::from_epsg(src as u32)
            .map_err(|e| crs_err(src, dst, &e.to_string()))?;
        let d = terrio_crs::SpatialRef::from_epsg(dst as u32)
            .map_err(|e| crs_err(src, dst, &e.to_string()))?;
        let t = terrio_crs::Transformer::new(&s, &d)
            .map_err(|e| crs_err(src, dst, &e.to_string()))?;
        Ok(Transformer::Terrio(t))
    }

    pub fn fallback_from_env(src: u16, dst: u16) -> KResult<Transformer> {
        let raw = std::env::var("GIS_KERNEL_PROJ_FALLBACK").map_err(|_| {
            KError::new(
                "CRS_UNVERIFIED",
                "crs",
                format!(
                    "EPSG:{src} or EPSG:{dst} is not verified by the conformance set (design summary §5) and no proj fallback is configured (GIS_KERNEL_PROJ_FALLBACK unset); refusing to use the unverified terrio result"
                ),
                "configure GIS_KERNEL_PROJ_FALLBACK with the PROJ fallback command, or restrict the pipe to verified CRS codes",
            )
        })?;
        let cmd: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
        if cmd.is_empty() {
            return Err(crs_err(src, dst, "empty GIS_KERNEL_PROJ_FALLBACK"));
        }
        Ok(Transformer::FallbackProj { cmd, src, dst })
    }

    pub fn is_fallback(&self) -> bool {
        matches!(self, Transformer::FallbackProj { .. })
    }

    /// Transform points in place; failures become NaN (never a guess).
    pub fn transform_batch(&self, pts: &mut [(f64, f64)]) -> KResult<()> {
        match self {
            Transformer::Terrio(t) => {
                t.transform_slice_or_nan(pts)
                    .map_err(|e| KError::new("CRS_TRANSFORM_FAILED", "crs", format!("terrio transform failed: {e}"), "check the points against the CRS area of use"))?;
                Ok(())
            }
            Transformer::FallbackProj { cmd, src, dst } => {
                const CHUNK: usize = 65_536;
                for chunk in pts.chunks_mut(CHUNK) {
                    let payload = serde_json::json!({
                        "src": src, "dst": dst,
                        "points": chunk.iter().map(|(x, y)| serde_json::json!([x, y])).collect::<Vec<_>>(),
                    });
                    // the fallback is a persistent worker (one
                    // process per kernel lifetime, newline-delimited JSON);
                    // earlier code spawned a fresh interpreter per
                    // batch — ~0.2 s of interpreter+pyproj startup each.
                    let resp = fallback_call(cmd, &payload)
                        .map_err(|e| crs_err(*src, *dst, &e))?;
                    if let Some(e) = resp.get("error").and_then(|v| v.as_str()) {
                        return Err(crs_err(*src, *dst, &format!("proj fallback error: {e}")));
                    }
                    let arr = resp
                        .get("points")
                        .and_then(|v| v.as_array())
                        .ok_or_else(|| crs_err(*src, *dst, "fallback response has no 'points'"))?;
                    if arr.len() != chunk.len() {
                        return Err(crs_err(*src, *dst, "fallback returned a different point count"));
                    }
                    for (slot, v) in chunk.iter_mut().zip(arr.iter()) {
                        match (v.get(0).and_then(|x| x.as_f64()), v.get(1).and_then(|x| x.as_f64())) {
                            (Some(x), Some(y)) => *slot = (x, y),
                            _ => *slot = (f64::NAN, f64::NAN),
                        }
                    }
                }
                Ok(())
            }
        }
    }

    pub fn transform_point(&self, x: f64, y: f64) -> KResult<(f64, f64)> {
        Ok(self.transform_points(&[(x, y)])?[0])
    }

    /// Transform several points in ONE batch (call sites that used
    /// to issue one `transform_point` per point paid one fallback round
    /// trip — formerly one process spawn — per point). Any point that
    /// does not transform is an error, matching `transform_point`.
    pub fn transform_points(&self, pts: &[(f64, f64)]) -> KResult<Vec<(f64, f64)>> {
        let mut v = pts.to_vec();
        self.transform_batch(&mut v)?;
        for (i, (x, y)) in v.iter().enumerate() {
            if !(x.is_finite() && y.is_finite()) {
                return Err(KError::new(
                    "CRS_TRANSFORM_FAILED",
                    "crs",
                    format!("point {} ({}, {}) does not transform", i, pts[i].0, pts[i].1),
                    "check the point against the CRS area of use",
                ));
            }
        }
        Ok(v)
    }
}

// ---------------- persistent proj fallback worker ----------------

struct FallbackWorker {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

/// One worker per kernel process, keyed by the configured command. The
/// kernel server is long-lived (stdio session), so the interpreter +
/// pyproj import cost is paid once, not per transform batch.
static FALLBACK_WORKER: std::sync::Mutex<Option<(Vec<String>, FallbackWorker)>> =
    std::sync::Mutex::new(None);

fn fallback_spawn(cmd: &[String]) -> Result<FallbackWorker, String> {
    let mut child = std::process::Command::new(&cmd[0])
        .args(&cmd[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot spawn proj fallback '{}': {e}", cmd.join(" ")))?;
    let stdin = child.stdin.take().unwrap();
    let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    Ok(FallbackWorker { child, stdin, stdout })
}

fn fallback_call_once(cmd: &[String], payload: &serde_json::Value, force_respawn: bool) -> Result<serde_json::Value, String> {
    use std::io::BufRead as _;
    let mut slot = FALLBACK_WORKER.lock().unwrap_or_else(|p| p.into_inner());
    let need_spawn = force_respawn
        || match &*slot {
            Some((c, _)) => c != cmd,
            None => true,
        };
    if need_spawn {
        if let Some((_, mut old)) = slot.take() {
            let _ = old.child.kill();
            let _ = old.child.wait();
        }
        *slot = Some((cmd.to_vec(), fallback_spawn(cmd)?));
    }
    let (_, w) = slot.as_mut().unwrap();
    w.stdin
        .write_all(payload.to_string().as_bytes())
        .and_then(|_| w.stdin.write_all(b"\n"))
        .and_then(|_| w.stdin.flush())
        .map_err(|e| format!("proj fallback write failed: {e}"))?;
    let mut line = String::new();
    let n = w
        .stdout
        .read_line(&mut line)
        .map_err(|e| format!("proj fallback read failed: {e}"))?;
    if n == 0 {
        return Err("proj fallback process closed its output (died?)".to_string());
    }
    serde_json::from_str(&line).map_err(|e| format!("bad fallback response: {e}"))
}

/// One request/response round trip against the persistent worker; on a
/// transport failure the worker is respawned and the (pure) request is
/// retried exactly once.
fn fallback_call(cmd: &[String], payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    match fallback_call_once(cmd, payload, false) {
        Ok(v) => Ok(v),
        Err(_) => fallback_call_once(cmd, payload, true),
    }
}

fn crs_err(src: u16, dst: u16, detail: &str) -> KError {
    KError::new(
        "CRS_TRANSFORM_FAILED",
        "crs",
        format!("EPSG:{src} -> EPSG:{dst}: {detail}"),
        "check both CRS codes and the data extent, then re-run",
    )
}

// ------------------------------- operators -------------------------------

/// Warp `r` onto a grid in `dst_epsg` (inverse mapping; every output cell
/// centre is transformed back into the source CRS and sampled there).
/// `method`: nearest|bilinear|cubic. Nodata propagates: a sample whose
/// centre pixel is nodata is nodata; bilinear/cubic renormalise weights
/// over the valid neighbours and fall back to nodata when none is valid.
pub fn reproject(r: &RasterData, dst_epsg: u16, method: &str, tr_fwd: &Transformer, tr_inv: &Transformer) -> KResult<RasterData> {
    let t = &r.transform;
    // Output bbox: densified input-extent boundary, transformed.
    let mut edge: Vec<(f64, f64)> = Vec::new();
    let (w, h) = (r.width as f64, r.height as f64);
    for i in 0..=40 {
        let f = i as f64 / 40.0;
        for c in [t.to_world(f * w, 0.0), t.to_world(f * w, h), t.to_world(0.0, f * h), t.to_world(w, f * h)] {
            edge.push((c.x, c.y));
        }
    }
    let mut fwd = edge.clone();
    tr_fwd.transform_batch(&mut fwd)?;
    let mut bb = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for (x, y) in &fwd {
        if x.is_finite() && y.is_finite() {
            bb[0] = bb[0].min(*x);
            bb[1] = bb[1].min(*y);
            bb[2] = bb[2].max(*x);
            bb[3] = bb[3].max(*y);
        }
    }
    if !bb[0].is_finite() {
        return Err(KError::new("CRS_TRANSFORM_FAILED", "crs", "no extent point transformed into the target CRS", "check the target CRS area of use"));
    }
    // Cell size: ground size of one source pixel, measured in dst units.
    let c = t.to_world(0.5, 0.5);
    let cx = t.to_world(1.5, 0.5);
    let cy = t.to_world(0.5, 1.5);
    // one batched call instead of three single-point calls.
    let tp = tr_fwd.transform_points(&[(c.x, c.y), (cx.x, cx.y), (cy.x, cy.y)])?;
    let (pc, px, py) = (tp[0], tp[1], tp[2]);
    let cell_x = ((px.0 - pc.0).powi(2) + (px.1 - pc.1).powi(2)).sqrt();
    let cell_y = ((py.0 - pc.0).powi(2) + (py.1 - pc.1).powi(2)).sqrt();
    if !(cell_x > 0.0 && cell_y > 0.0) {
        return Err(KError::new("CRS_TRANSFORM_FAILED", "crs", "degenerate target cell size", "check the target CRS"));
    }
    // Pad the extent by half a cell on each side (the GDAL convention):
    // the densified boundary is the true extent, and output centres must
    // cover it, not just touch it.
    bb[0] -= cell_x / 2.0;
    bb[1] -= cell_y / 2.0;
    bb[2] += cell_x / 2.0;
    bb[3] += cell_y / 2.0;
    let nx = (((bb[2] - bb[0]) / cell_x).round() as u32).max(1);
    let ny = (((bb[3] - bb[1]) / cell_y).round() as u32).max(1);
    // A warp whose target grid explodes (classically: data reprojected
    // into a CRS whose area of use is on another continent) is refused,
    // not attempted — the grid size is a computed fact, not a guess.
    if (nx as u64) * (ny as u64) > 10_000_000 {
        return Err(KError::new(
            "CRS_TRANSFORM_FAILED",
            "crs",
            format!("target grid would be {nx}x{ny} (>10M cells): the target CRS's area of use does not cover this data at its native resolution"),
            "choose a target CRS whose area of use covers the data, or aggregate first",
        ));
    }
    let out_transform = GeoTransform {
        origin_x: bb[0],
        origin_y: bb[3],
        pixel_width: (bb[2] - bb[0]) / nx as f64,
        pixel_height: -(bb[3] - bb[1]) / ny as f64,
    };
    // Inverse-map every output centre into source pixel coordinates.
    let mut centres: Vec<(f64, f64)> = Vec::with_capacity((nx * ny) as usize);
    for row in 0..ny {
        for col in 0..nx {
            let p = out_transform.to_world(col as f64 + 0.5, row as f64 + 0.5);
            centres.push((p.x, p.y));
        }
    }
    tr_inv.transform_batch(&mut centres)?;
    let nodata_out = r.nodata.unwrap_or(f64::NAN);
    let mut bands: Vec<BandData> = Vec::new();
    for band in &r.bands {
        let mut data = vec![nodata_out as f32; (nx * ny) as usize];
        for (i, (sx, sy)) in centres.iter().enumerate() {
            if !sx.is_finite() || !sy.is_finite() {
                continue;
            }
            // Fractional pixel-centre coordinates in the source grid.
            let fx = (sx - t.origin_x) / t.pixel_width - 0.5;
            let fy = (sy - t.origin_y) / t.pixel_height - 0.5;
            if let Some(v) = sample(r, band, fx, fy, method) {
                data[i] = v;
            }
        }
        bands.push(BandData { name: band.name.clone(), data });
    }
    let mut out = RasterData {
        name: r.name.clone(),
        width: nx,
        height: ny,
        bands,
        transform: out_transform,
        epsg: dst_epsg,
        nodata: r.nodata,
        data_kind: r.data_kind.clone(),
        data_type: r.data_type.clone(),
        claimed: Vec::new(),
        last_resample: Some(method.to_string()),
    };
    out.refresh_claimed();
    Ok(out)
}

fn sample(r: &RasterData, band: &BandData, fx: f64, fy: f64, method: &str) -> Option<f32> {
    let (w, h) = (r.width as i64, r.height as i64);
    let at = |c: i64, rr: i64| -> Option<f32> {
        if c < 0 || rr < 0 || c >= w || rr >= h {
            return None;
        }
        let v = band.data[(rr * w + c) as usize];
        r.is_valid_value(v).then_some(v)
    };
    match method {
        "nearest" => at(fx.round() as i64, fy.round() as i64),
        "bilinear" => {
            // A nodata centre pixel stays nodata (mask propagation).
            at(fx.round() as i64, fy.round() as i64)?;
            let (x0, y0) = (fx.floor(), fy.floor());
            let (dx, dy) = (fx - x0, fy - y0);
            let mut sum = 0.0f64;
            let mut wsum = 0.0f64;
            for (dc, dr, wgt) in [
                (0i64, 0i64, (1.0 - dx) * (1.0 - dy)),
                (1, 0, dx * (1.0 - dy)),
                (0, 1, (1.0 - dx) * dy),
                (1, 1, dx * dy),
            ] {
                if let Some(v) = at(x0 as i64 + dc, y0 as i64 + dr) {
                    sum += v as f64 * wgt;
                    wsum += wgt;
                }
            }
            if wsum > 0.0 {
                Some((sum / wsum) as f32)
            } else {
                None
            }
        }
        "cubic" => {
            at(fx.round() as i64, fy.round() as i64)?;
            // Catmull-Rom over the 4x4 neighbourhood; if any tap is
            // nodata/outside, fall back to the nodata-aware bilinear.
            let (x0, y0) = (fx.floor() as i64, fy.floor() as i64);
            let mut taps = [[0.0f64; 4]; 4];
            let mut complete = true;
            for dr in 0..4i64 {
                for dc in 0..4i64 {
                    match at(x0 + dc - 1, y0 + dr - 1) {
                        Some(v) => taps[dr as usize][dc as usize] = v as f64,
                        None => complete = false,
                    }
                }
            }
            if !complete {
                return sample(r, band, fx, fy, "bilinear");
            }
            let cr = |p0: f64, p1: f64, p2: f64, p3: f64, t: f64| {
                0.5 * (2.0 * p1
                    + (-p0 + p2) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
                    + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t)
            };
            let (dx, dy) = (fx - fx.floor(), fy - fy.floor());
            let rows: Vec<f64> = (0..4)
                .map(|r_i| cr(taps[r_i][0], taps[r_i][1], taps[r_i][2], taps[r_i][3], dx))
                .collect();
            Some(cr(rows[0], rows[1], rows[2], rows[3], dy) as f32)
        }
        _ => None,
    }
}

/// Mask `r` by polygon features (in the raster's own CRS): pixels whose
/// centre falls inside any polygon (holes excluded) keep their value,
/// all others become nodata. The grid itself is unchanged (the GDAL
/// `rasterio.mask(..., crop=False)` semantics).
pub fn clip_mask(r: &RasterData, polygons: &[Vec<Vec<(f64, f64)>>]) -> RasterData {
    let nodata_out = r.nodata.unwrap_or(f64::NAN);
    // the inclusion mask is band-independent — compute it once.
    // (Previously the full point-in-polygon test ran once per band.)
    let mut mask = vec![true; (r.width as usize) * (r.height as usize)];
    for row in 0..r.height {
        for col in 0..r.width {
            let p = r.transform.to_world(col as f64 + 0.5, row as f64 + 0.5);
            if !point_in_any_polygon(p.x, p.y, polygons) {
                mask[(row * r.width + col) as usize] = false;
            }
        }
    }
    let mut bands = Vec::new();
    for band in &r.bands {
        let mut data = band.data.clone();
        for (i, inside) in mask.iter().enumerate() {
            if !inside {
                data[i] = nodata_out as f32;
            }
        }
        bands.push(BandData { name: band.name.clone(), data });
    }
    let mut out = RasterData {
        name: r.name.clone(),
        width: r.width,
        height: r.height,
        bands,
        transform: r.transform,
        epsg: r.epsg,
        nodata: r.nodata,
        data_kind: r.data_kind.clone(),
        data_type: r.data_type.clone(),
        claimed: Vec::new(),
        last_resample: r.last_resample.clone(),
    };
    out.refresh_claimed();
    out
}

fn point_in_ring(x: f64, y: f64, ring: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = ring[i];
        let (xj, yj) = ring[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn point_in_any_polygon(x: f64, y: f64, polygons: &[Vec<Vec<(f64, f64)>>]) -> bool {
    polygons.iter().any(|part| {
        !part.is_empty()
            && point_in_ring(x, y, &part[0])
            && !part[1..].iter().any(|hole| point_in_ring(x, y, hole))
    })
}

/// NDVI from two bands by index (indices are resolved from semantic names
/// by the caller). Output: single band "NDVI", Float32; nodata wherever
/// either input is nodata or the denominator is zero. The output nodata
/// value is the input's nodata, or -9999 when the input declares none.
pub fn ndvi(r: &RasterData, nir: usize, red: usize) -> RasterData {
    let nd = r.nodata.unwrap_or(-9999.0);
    let (nb, rb) = (&r.bands[nir], &r.bands[red]);
    let mut data = Vec::with_capacity(nb.data.len());
    for (nv, rv) in nb.data.iter().zip(rb.data.iter()) {
        let v = if r.is_valid_value(*nv) && r.is_valid_value(*rv) && (*nv + *rv) != 0.0 {
            (*nv - *rv) / (*nv + *rv)
        } else {
            nd as f32
        };
        data.push(v);
    }
    let mut out = RasterData {
        name: format!("{}-ndvi", r.name),
        width: r.width,
        height: r.height,
        bands: vec![BandData { name: "NDVI".into(), data }],
        transform: r.transform,
        epsg: r.epsg,
        nodata: Some(nd),
        data_kind: "continuous".into(),
        data_type: "Float32".into(),
        claimed: Vec::new(),
        last_resample: r.last_resample.clone(),
    };
    out.refresh_claimed();
    out
}

/// The theoretical nodata mask of an NDVI output: union of the two input
/// bands' invalid masks plus zero-denominator cells. The nodata gate
/// compares an actual NDVI output against this (design summary §4.1).
pub fn ndvi_expected_invalid(r: &RasterData, nir: usize, red: usize) -> Vec<bool> {
    let (nb, rb) = (&r.bands[nir], &r.bands[red]);
    nb.data
        .iter()
        .zip(rb.data.iter())
        .map(|(nv, rv)| !(r.is_valid_value(*nv) && r.is_valid_value(*rv) && (*nv + *rv) != 0.0))
        .collect()
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ZonalResult {
    pub count: u64,
    pub sum: Option<f64>,
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Per-zone statistics over one band, via the upstream
/// `rustgis-analysis::zonal_statistics` body (which excludes nodata/NaN
/// cells itself). `zones_ll` are polygon parts in WGS 84 lon/lat — the
/// upstream contract — one entry per zone feature.
pub fn zonal_stats(
    r: &RasterData,
    band: usize,
    zones_ll: &[Vec<Vec<Vec<(f64, f64)>>>],
) -> KResult<Vec<ZonalResult>> {
    let mut out = Vec::new();
    // when the raster itself is lon/lat, each zone is evaluated
    // on the pixel window covering its bbox (plus a 1-cell margin)
    // instead of re-scanning the whole raster per zone. Inclusion is
    // still decided by the upstream body on pixel centres, and a pixel
    // centre inside the polygon is necessarily inside this window, so
    // the statistics are identical; only the scanned area shrinks.
    // Projected rasters keep the original full-raster path (the
    // upstream lon/lat-zone contract is not windowed there).
    let mut full: Option<Raster> = None;
    for zone in zones_ll {
        // One upstream "polygon" per part: rings of Coords.
        let polygons: Vec<Vec<Vec<rustgis_data::Coord>>> = zone
            .iter()
            .map(|part| {
                part.iter()
                    .map(|ring| {
                        ring.iter()
                            .map(|(x, y)| rustgis_data::Coord::new(*x, *y))
                            .collect::<Vec<rustgis_data::Coord>>()
                    })
                    .collect::<Vec<Vec<rustgis_data::Coord>>>()
            })
            .collect();
        let windowed = if r.epsg == 4326 { zone_window(r, band, zone) } else { None };
        let stats = match &windowed {
            Some(sub) => {
                let up = sub.to_upstream()?;
                rustgis_analysis::rasterops::zonal_statistics(&up, &[0], &polygons)
            }
            None => {
                if full.is_none() {
                    full = Some(r.to_upstream()?);
                }
                rustgis_analysis::rasterops::zonal_statistics(full.as_ref().unwrap(), &[band], &polygons)
            }
        }
        .map_err(|e| KError::new("OP_FAILED", "eval", format!("zonal_statistics failed: {e}"), "check the zones against the raster extent"))?;
        let s = stats.into_iter().next().unwrap_or_default();
        out.push(ZonalResult { count: s.count as u64, sum: s.sum, mean: s.mean, min: s.min, max: s.max });
    }
    Ok(out)
}

/// Pixel window (sub-raster with only `band`, transform shifted) that
/// covers a lon/lat zone's bbox plus a 1-cell margin, or None when the
/// zone does not overlap the raster. Caller guarantees r.epsg == 4326
/// so zone coordinates are in raster coordinates.
fn zone_window(r: &RasterData, band_idx: usize, zone: &[Vec<Vec<(f64, f64)>>]) -> Option<RasterData> {
    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for part in zone {
        for ring in part {
            for (x, y) in ring {
                minx = minx.min(*x);
                maxx = maxx.max(*x);
                miny = miny.min(*y);
                maxy = maxy.max(*y);
            }
        }
    }
    if !minx.is_finite() {
        return None;
    }
    let t = &r.transform;
    let fx = |x: f64| (x - t.origin_x) / t.pixel_width;
    let fy = |y: f64| (y - t.origin_y) / t.pixel_height;
    let (mut c0, mut c1) = (fx(minx).floor() as i64 - 1, fx(maxx).ceil() as i64 + 1);
    let (mut r0, mut r1) = (fy(maxy).floor() as i64 - 1, fy(miny).ceil() as i64 + 1);
    c0 = c0.max(0);
    r0 = r0.max(0);
    c1 = c1.min(r.width as i64);
    r1 = r1.min(r.height as i64);
    if c0 >= c1 || r0 >= r1 {
        return None;
    }
    let (c0, c1, r0, r1) = (c0 as usize, c1 as usize, r0 as usize, r1 as usize);
    Some(window_band_idx(r, band_idx, r0, r1, c0, c1))
}

/// Slice rows [r0, r1) x cols [c0, c1) of one band into a new
/// single-band RasterData with the transform origin shifted.
fn window_band_idx(r: &RasterData, band_idx: usize, r0: usize, r1: usize, c0: usize, c1: usize) -> RasterData {
    let band = &r.bands[band_idx];
    let w = c1 - c0;
    let mut data = Vec::with_capacity(w * (r1 - r0));
    for row in r0..r1 {
        let start = row * (r.width as usize) + c0;
        data.extend_from_slice(&band.data[start..start + w]);
    }
    RasterData {
        name: r.name.clone(),
        width: w as u32,
        height: (r1 - r0) as u32,
        bands: vec![BandData { name: band.name.clone(), data }],
        transform: GeoTransform {
            origin_x: r.transform.origin_x + (c0 as f64) * r.transform.pixel_width,
            origin_y: r.transform.origin_y + (r0 as f64) * r.transform.pixel_height,
            pixel_width: r.transform.pixel_width,
            pixel_height: r.transform.pixel_height,
        },
        epsg: r.epsg,
        nodata: r.nodata,
        data_kind: r.data_kind.clone(),
        data_type: r.data_type.clone(),
        claimed: Vec::new(),
        last_resample: r.last_resample.clone(),
    }
}

/// Read a raster file through the pinned upstream reader.
pub fn read_raster_file(path: &std::path::Path) -> KResult<RasterData> {
    let r = rustgis_data::raster::read_path(path).map_err(|e| {
        KError::new("READ_FAILED", "inspect", format!("cannot read raster '{}': {e}", path.display()), "check the path and format, then retry")
    })?;
    Ok(RasterData::from_upstream(&r))
}

/// Write a raster as GeoTIFF through the pinned upstream writer.
pub fn write_geotiff(r: &RasterData, path: &std::path::Path) -> KResult<usize> {
    let upstream = r.to_upstream()?;
    let bytes = rustgis_data::raster::geotiff::write_all(&upstream).map_err(|e| {
        KError::new("WRITE_FAILED", "export", format!("GeoTIFF write failed: {e}"), "check the raster and the target format")
    })?;
    std::fs::write(path, &bytes).map_err(|e| {
        KError::new("WRITE_FAILED", "export", format!("cannot write '{}': {e}", path.display()), "check the target directory permissions")
    })?;
    Ok(bytes.len())
}

pub fn resample_methods() -> [&'static str; 3] {
    ["nearest", "bilinear", "cubic"]
}

pub fn check_resample_legal(kind: &str, method: &str) -> Option<String> {
    if kind == "categorical" && method != "nearest" {
        return Some(format!(
            "categorical data may only be resampled with 'nearest', not '{method}' (design summary §4.1 resample gate)"
        ));
    }
    None
}
