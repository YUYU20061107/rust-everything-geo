//! Strict declaration + plausibility check, never coordinate guessing.
//! Computation remains on the original planar grid; the inverse transform is
//! only for rejecting coordinates beyond the declared EPSG area of use.
use crate::{Point, Res};
use std::{
    ffi::c_void,
    os::raw::{c_char, c_int},
    ptr::{null, null_mut},
};

type H = *mut c_void;
extern "C" {
    fn OSRSetPROJEnableNetwork(enabled: c_int);
    fn OSRNewSpatialReference(wkt: *const c_char) -> H;
    fn OSRDestroySpatialReference(srs: H);
    fn OSRImportFromEPSG(srs: H, code: c_int) -> c_int;
    fn OSRSetAxisMappingStrategy(srs: H, strategy: c_int);
    fn OSRIsProjected(srs: H) -> c_int;
    fn OSRIsCompound(srs: H) -> c_int;
    fn OSRGetAxesCount(srs: H) -> c_int;
    fn OSRGetLinearUnits(srs: H, name: *mut *mut c_char) -> f64;
    fn OSRGetAreaOfUse(
        srs: H,
        w: *mut f64,
        s: *mut f64,
        e: *mut f64,
        n: *mut f64,
        name: *mut *const c_char,
    ) -> c_int;
    fn OCTNewCoordinateTransformation(src: H, dst: H) -> H;
    fn OCTDestroyCoordinateTransformation(ct: H);
    fn OCTTransform(ct: H, count: c_int, x: *mut f64, y: *mut f64, z: *mut f64) -> c_int;
}

struct Srs(H);
impl Drop for Srs {
    fn drop(&mut self) {
        unsafe { OSRDestroySpatialReference(self.0) }
    }
}
impl Srs {
    fn epsg(code: i32) -> Res<Self> {
        // SAFETY: allocated handles are checked and uniquely owned. The null
        // WKT creates an empty CRS; traditional GIS order gives x,y / lon,lat.
        unsafe {
            let h = OSRNewSpatialReference(null());
            if h.is_null() {
                return Err("failed to allocate spatial reference".into());
            }
            let srs = Self(h);
            if OSRImportFromEPSG(h, code) != 0 {
                return Err(format!(
                    "cannot resolve EPSG:{code} in the local PROJ database"
                ));
            }
            OSRSetAxisMappingStrategy(h, 0);
            Ok(srs)
        }
    }
}
struct Transform(H);
impl Drop for Transform {
    fn drop(&mut self) {
        unsafe { OCTDestroyCoordinateTransformation(self.0) }
    }
}
pub struct Grid {
    inverse: Transform,
    // Retain CRS objects until after the transformation has been dropped.
    _src: Srs,
    _dst: Srs,
    bounds: [f64; 4],
    pub epsg: i32,
}
fn epsg(s: &str) -> Res<i32> {
    let digits = s.strip_prefix("EPSG:").unwrap_or("");
    if !digits.is_empty() && !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit())
    {
        if let Ok(v) = digits.parse::<i32>() {
            return Ok(v);
        }
    }
    Err(format!(
        "expected explicit CRS EPSG:<positive integer>, got {s}"
    ))
}

impl Grid {
    pub fn new(a: &str, b: &str) -> Res<Self> {
        let epsg = match (epsg(a)?, epsg(b)?) {
            (x, y) if x == y => x,
            _ => {
                return Err(
                    "CRS mismatch; reproject both CSVs to the same projected metre EPSG first"
                        .into(),
                )
            }
        };
        // SAFETY: the CLI is single-threaded, creates one grid, and runs all
        // checks locally. No remote datum-grid retrieval is attempted.
        unsafe {
            OSRSetPROJEnableNetwork(0);
        }
        let src = Srs::epsg(epsg)?;
        let dst = Srs::epsg(4326)?;
        let (mut w, mut s, mut e, mut n) = (0., 0., 0., 0.);
        // SAFETY: live SRS handles; optional unit/area names are not retained.
        let inverse = unsafe {
            if OSRIsProjected(src.0) == 0
                || OSRIsCompound(src.0) != 0
                || OSRGetAxesCount(src.0) != 2
                || OSRGetLinearUnits(src.0, null_mut()) != 1.
            {
                return Err(format!(
                    "EPSG:{epsg} is not a 2D projected metre CRS; reproject first"
                ));
            }
            if OSRGetAreaOfUse(src.0, &mut w, &mut s, &mut e, &mut n, null_mut()) == 0
                || ![w, s, e, n].iter().all(|v| v.is_finite())
                || s >= n
                || w == e
            {
                return Err(format!("EPSG:{epsg} has no usable area of use"));
            }
            let h = OCTNewCoordinateTransformation(src.0, dst.0);
            if h.is_null() {
                return Err(format!("cannot validate EPSG:{epsg} against WGS84"));
            }
            Transform(h)
        };
        Ok(Self {
            inverse,
            _src: src,
            _dst: dst,
            bounds: [w, s, e, n],
            epsg,
        })
    }
    pub fn check(&self, points: &[Point]) -> Res<()> {
        let [w, s, e, n] = self.bounds;
        let tol = 1e-8;
        for (batch, part) in points.chunks(4096).enumerate() {
            let mut lon: Vec<_> = part.iter().map(|p| p.x).collect();
            let mut lat: Vec<_> = part.iter().map(|p| p.y).collect();
            // SAFETY: distinct, mutable equal-sized buffers, len <= 4096.
            let ok = unsafe {
                OCTTransform(
                    self.inverse.0,
                    part.len() as i32,
                    lon.as_mut_ptr(),
                    lat.as_mut_ptr(),
                    null_mut(),
                )
            };
            if ok == 0 {
                return Err(format!(
                    "invalid projected coordinates for EPSG:{} in block beginning at CSV line {}",
                    self.epsg,
                    2 + 4096 * batch
                ));
            }
            for (i, (&x, &y)) in lon.iter().zip(&lat).enumerate() {
                let inside_longitude = |x: f64| {
                    if w <= e {
                        x >= w - tol && x <= e + tol
                    } else {
                        x >= w - tol || x <= e + tol
                    }
                };
                let inside =
                    inside_longitude(x) || ((x.abs() - 180.).abs() <= tol && inside_longitude(-x));
                if !x.is_finite() || !y.is_finite() || !inside || y < s - tol || y > n + tol {
                    return Err(format!("line {}: coordinates outside EPSG:{} area of use; check CRS, units and axis order",2+4096*batch+i,self.epsg));
                }
            }
        }
        Ok(())
    }
}
