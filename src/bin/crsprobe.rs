//! CRS conformance probe (design summary §5): transforms point sets with
//! terrio-crs only, over a JSON stdio protocol, so the pyproj/GDAL oracle
//! script can compare results point by point.
//!
//! Protocol: stdin one JSON object
//!   {"jobs":[{"src":4326,"dst":32649,"points":[[x,y],...]}, ...]}
//! Points on the wire are always in (east, north) order — (lon, lat) for
//! geographic CRSs, (easting, northing) for projected ones. terrio's
//! Transformer also works in traditional GIS order (its own doc example
//! feeds (lon, lat) into an EPSG:4326 -> EPSG:32632 transformer), so no
//! axis swapping is applied anywhere in this probe.
//! stdout: {"results":[{"src":..,"dst":..,"ok":bool,
//!          "points":[[x,y]|null,...], "error": "..."?}]}

use serde_json::{json, Value as Json};
use std::io::Read as _;
use terrio_crs::{SpatialRef, Transformer};

fn run() -> Result<Json, String> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).map_err(|e| e.to_string())?;
    let req: Json = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let jobs = req.get("jobs").and_then(|v| v.as_array()).ok_or("missing 'jobs'")?;
    let mut results = Vec::new();
    for job in jobs {
        let src_code = job.get("src").and_then(|v| v.as_u64()).ok_or("job missing 'src'")? as u32;
        let dst_code = job.get("dst").and_then(|v| v.as_u64()).ok_or("job missing 'dst'")? as u32;
        let points = job.get("points").and_then(|v| v.as_array()).ok_or("job missing 'points'")?;
        let out = transform_job(src_code, dst_code, points);
        results.push(out);
    }
    Ok(json!({"results": results}))
}

fn transform_job(src_code: u32, dst_code: u32, points: &[Json]) -> Json {
    let base = json!({"src": src_code, "dst": dst_code});
    let (src, dst) = match (SpatialRef::from_epsg(src_code), SpatialRef::from_epsg(dst_code)) {
        (Ok(s), Ok(d)) => (s, d),
        (Err(e), _) | (_, Err(e)) => {
            let mut o = base;
            o["ok"] = json!(false);
            o["error"] = json!(format!("SpatialRef::from_epsg: {e}"));
            o["points"] = json!(vec![Json::Null; points.len()]);
            return o;
        }
    };
    let tr = match Transformer::new(&src, &dst) {
        Ok(t) => t,
        Err(e) => {
            let mut o = base;
            o["ok"] = json!(false);
            o["error"] = json!(format!("Transformer::new: {e}"));
            o["points"] = json!(vec![Json::Null; points.len()]);
            return o;
        }
    };
    let mut out_points = Vec::new();
    let mut n_err = 0usize;
    for p in points {
        let (x, y) = (p[0].as_f64().unwrap_or(f64::NAN), p[1].as_f64().unwrap_or(f64::NAN));
        match tr.transform(x, y) {
            Ok((fx, fy)) => {
                if fx.is_finite() && fy.is_finite() {
                    out_points.push(json!([fx, fy]));
                } else {
                    n_err += 1;
                    out_points.push(Json::Null);
                }
            }
            Err(_) => {
                n_err += 1;
                out_points.push(Json::Null);
            }
        }
    }
    let mut o = base;
    o["ok"] = json!(n_err == 0);
    o["n_errors"] = json!(n_err);
    o["points"] = json!(out_points);
    o
}

fn main() {
    match run() {
        Ok(v) => println!("{v}"),
        Err(e) => {
            println!("{}", json!({"results": [], "fatal": e}));
            std::process::exit(1);
        }
    }
}
