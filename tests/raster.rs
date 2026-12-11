//! Raster integration tests: raster chain (inspect/reproject/ndvi/zonal_stats),
//! the three raster gates with negative injections, and the proj fallback.
//! Analytic expectations come from the constants in testdata::s2_scene_bands.

use gis_kernel::kernel::Kernel;
use gis_kernel::testdata;
use serde_json::{json, Value as Json};
use std::path::PathBuf;

fn kernel() -> (Kernel, PathBuf) {
    // Unique dir per test: tests run in parallel threads in one process,
    // and sharing fixture filenames makes the upstream reader (correctly)
    // report "file changed while reading".
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("gis-kernel-raster-test-{}-{n}", std::process::id()));
    let env_dir = dir.join("envelopes");
    std::fs::create_dir_all(&env_dir).unwrap();
    let mut k = Kernel::new();
    k.envelope_dir = env_dir;
    (k, dir)
}

fn register_raster(k: &mut Kernel, dir: &std::path::Path, r: &gis_kernel::raster::RasterData, data_kind: Option<&str>) -> String {
    let path = dir.join(format!("{}.tif", r.name));
    let _ = std::fs::remove_file(&path);
    gis_kernel::raster::write_geotiff(r, &path).unwrap();
    let mut args = json!({"source": path.to_string_lossy()});
    if let Some(kind) = data_kind {
        args["data_kind"] = json!(kind);
    }
    let out = k.tool_inspect(&args);
    assert_eq!(out["ok"], json!(true), "raster inspect failed: {out}");
    out["handle"].as_str().unwrap().to_string()
}

fn register_vector(k: &mut Kernel, dir: &std::path::Path, name: &str, ds: &rustgis_data::Dataset) -> String {
    let path = dir.join(format!("{name}.gpkg"));
    let _ = std::fs::remove_file(&path);
    rustgis_data::io::write_path_in(ds, &path, ds.coord_crs()).unwrap();
    let out = k.tool_inspect(&json!({"source": path.to_string_lossy()}));
    assert_eq!(out["ok"], json!(true), "inspect failed: {out}");
    out["handle"].as_str().unwrap().to_string()
}

fn eval_pipe(k: &mut Kernel, pipe: &str, inputs: &[(&str, &str)]) -> Json {
    let mut map = serde_json::Map::new();
    for (n, h) in inputs {
        map.insert(n.to_string(), json!(h));
    }
    k.tool_eval(&json!({"pipe": pipe, "inputs": Json::Object(map)}))
}

#[test]
fn raster_inspect_and_verify_gates_pass() {
    let (mut k, dir) = kernel();
    let h = register_raster(&mut k, &dir, &testdata::s2_utm(), None);
    let insp = k.tool_inspect(&json!({"source": h}));
    assert_eq!(insp["kind"], json!("raster"));
    assert_eq!(insp["crs"]["state"], json!("verified"));
    assert_eq!(insp["bands"][0]["name"], json!("B04"));
    assert_eq!(insp["bands"][1]["role"], json!("nir"));
    // B04: 3072 pixels - 40 nodata = 3032 valid.
    assert_eq!(insp["bands"][0]["stats"]["count"], json!(3032));
    let v = k.tool_verify(&json!({"handle": h}));
    assert_eq!(v["ok"], json!(true), "verify failed: {v}");
    for g in ["crs", "nodata", "resample", "extent"] {
        assert!(v["passed"].as_array().unwrap().iter().any(|x| x == g), "gate {g} not passed: {v}");
    }
    assert_eq!(v["not_supported"], json!(["topology", "units"]));
}

#[test]
fn ndvi_zonal_chain_matches_analytic() {
    let (mut k, dir) = kernel();
    let s2 = register_raster(&mut k, &dir, &testdata::s2_utm(), None);
    let zones = register_vector(&mut k, &dir, "zones_utm", &testdata::zones_utm());
    let out_path = dir.join("zonal_out.gpkg");
    let pipe = format!(
        "load @s2 | ndvi nir band:B08 red band:B04 as ndvi | zonal_stats zones @zones field:zone_id stats mean,count as joined | export to {} format gpkg",
        out_path.display()
    );
    let plan = k.tool_plan(&json!({"pipe": pipe, "inputs": {"s2": s2, "zones": zones}}));
    assert_eq!(plan["ok"], json!(true), "plan failed: {plan}");
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();
    let permit = k.review_approve(&json!({"plan_id": plan_id}))["permit"].as_str().unwrap().to_string();
    let env = k.tool_eval(&json!({"plan_id": plan_id, "permit": permit}));
    assert_eq!(env["ok"], json!(true), "eval failed: {env}");
    // Read the written GeoPackage back through rustgis-data and check the
    // joined statistic fields against the analytic expectations.
    let (back, _report) = rustgis_data::io::read_path(&out_path).unwrap();
    let zid = back.fields.iter().position(|f| f.name == "zone_id").unwrap();
    let zm = back.fields.iter().position(|f| f.name == "z_mean").unwrap();
    let zc = back.fields.iter().position(|f| f.name == "z_count").unwrap();
    let mut by_zone = std::collections::HashMap::new();
    for row in back.features.rows() {
        let vals: Vec<rustgis_data::Value> = row.values().cloned().collect();
        let name = match &vals[zid] {
            rustgis_data::Value::Text(s) => s.clone(),
            other => panic!("zone_id not text: {other:?}"),
        };
        let num = |v: &rustgis_data::Value| match v {
            rustgis_data::Value::Float(x) => *x,
            other => panic!("stat not float: {other:?}"),
        };
        by_zone.insert(name, (num(&vals[zm]), num(&vals[zc])));
    }
    assert_eq!(by_zone.len(), 2);
    // Zone A: 1536 px - 25 nir-nodata = 1511 valid, all NDVI = 0.6.
    let (mean_a, count_a) = by_zone["A"];
    assert!((mean_a - 0.6).abs() < 1e-6, "zone A mean {mean_a}");
    assert_eq!(count_a, 1511.0, "zone A count");
    // Zone B: 1536 px - 40 red-nodata = 1496 valid, all NDVI = -1/9.
    let (mean_b, count_b) = by_zone["B"];
    assert!((mean_b - (-1.0 / 9.0)).abs() < 1e-6, "zone B mean {mean_b}");
    assert_eq!(count_b, 1496.0, "zone B count");
}

#[test]
fn ndvi_band_swap_injection_is_blocked() {
    let (mut k, dir) = kernel();
    let s2 = register_raster(&mut k, &dir, &testdata::s2_utm(), None);
    let env = eval_pipe(&mut k, "load @s2 | ndvi nir band:B04 red band:B08", &[("s2", &s2)]);
    assert_eq!(env["ok"], json!(false), "swapped bands must fail: {env}");
    assert_eq!(env["error"]["code"], json!("BAND_ORDER"), "wrong error: {env}");
}

#[test]
fn reproject_without_resample_is_schema_error() {
    let (mut k, dir) = kernel();
    let s2 = register_raster(&mut k, &dir, &testdata::s2_ll(), None);
    let env = eval_pipe(&mut k, "load @s2 | reproject EPSG:32649", &[("s2", &s2)]);
    assert_eq!(env["ok"], json!(false));
    assert_eq!(env["error"]["code"], json!("SCHEMA_INVALID"), "wrong error: {env}");
}

#[test]
fn reproject_ll_to_utm_kernel_level() {
    let (mut k, dir) = kernel();
    let s2 = register_raster(&mut k, &dir, &testdata::s2_ll(), None);
    let env = eval_pipe(&mut k, "load @s2 | reproject EPSG:32649 resample nearest", &[("s2", &s2)]);
    assert_eq!(env["ok"], json!(true), "reproject failed: {env}");
    let caps = env["capabilities_used"].as_array().unwrap();
    assert!(caps.iter().any(|c| c["what"] == "crs:EPSG:32649" && c["state"] == "verified"), "caps: {caps:?}");
    let size = env["stats"]["size"].as_array().unwrap();
    let (w, h) = (size[0].as_u64().unwrap(), size[1].as_u64().unwrap());
    assert!((58..=70).contains(&w) && (42..=54).contains(&h), "warped size {w}x{h}");
    // Nearest resampling preserves the value distribution: B04 mean close.
    let bands = env["stats"]["bands"].as_array().unwrap();
    let b04 = bands.iter().find(|b| b["name"] == "B04").unwrap();
    let mean = b04["mean"].as_f64().unwrap();
    assert!((mean - 1753.30).abs() / 1753.30 < 0.03, "B04 mean after warp {mean}");
}

#[test]
fn categorical_bilinear_injection_is_blocked() {
    let (mut k, dir) = kernel();
    let cls = register_raster(&mut k, &dir, &testdata::classes_utm(), Some("categorical"));
    let env = eval_pipe(&mut k, "load @c | reproject EPSG:4326 resample bilinear", &[("c", &cls)]);
    assert_eq!(env["ok"], json!(false), "bilinear on classes must fail: {env}");
    assert_eq!(env["error"]["code"], json!("RESAMPLE_ILLEGAL"), "wrong error: {env}");
    let env = eval_pipe(&mut k, "load @c | reproject EPSG:4326 resample nearest", &[("c", &cls)]);
    assert_eq!(env["ok"], json!(true), "nearest on classes must pass: {env}");
}

#[test]
fn nodata_pollution_gate_catches_unmasked_claim() {
    // Lib-level injection: an operator that counted nodata as data.
    let mut r = testdata::s2_utm();
    let unmasked = r.unmasked_stats(0);
    r.claimed[0] = Some(gis_kernel::raster::BandClaim {
        count: unmasked.count,
        mean: unmasked.mean.unwrap(),
    });
    let g = gis_kernel::raster_verify::gate_nodata(&r);
    assert_eq!(g.status, "failed");
    assert_eq!(g.code.as_deref(), Some("NODATA_POLLUTION"), "detail: {}", g.detail);
    // And the honest raster passes.
    let clean = testdata::s2_utm();
    assert_eq!(gis_kernel::raster_verify::gate_nodata(&clean).status, "passed");
}

#[test]
fn ndvi_mask_gate_catches_broken_propagation() {
    let r = testdata::s2_utm();
    let mut out = gis_kernel::raster::ndvi(&r, 1, 0);
    assert_eq!(gis_kernel::raster_verify::gate_ndvi_mask(&r, 1, 0, &out).status, "passed");
    // Break it: pretend one nodata pixel has a value.
    let idx = out.bands[0].data.iter().position(|&v| !out.is_valid_value(v)).unwrap();
    out.bands[0].data[idx] = 0.25;
    let g = gis_kernel::raster_verify::gate_ndvi_mask(&r, 1, 0, &out);
    assert_eq!(g.status, "failed");
    assert_eq!(g.code.as_deref(), Some("NODATA_POLLUTION"));
}

#[test]
fn raster_clip_crs_mix_injection_is_blocked() {
    let (mut k, dir) = kernel();
    let s2 = register_raster(&mut k, &dir, &testdata::s2_utm(), None);
    let zones_ll = register_vector(&mut k, &dir, "zones_ll", &testdata::zones_ll());
    let env = eval_pipe(&mut k, "load @s2 | clip @zones", &[("s2", &s2), ("zones", &zones_ll)]);
    assert_eq!(env["ok"], json!(false), "cross-CRS mask must fail: {env}");
    assert_eq!(env["error"]["code"], json!("CRS_MISMATCH"), "wrong error: {env}");
}

#[test]
fn raster_clip_mask_positive() {
    let (mut k, dir) = kernel();
    let s2 = register_raster(&mut k, &dir, &testdata::s2_utm(), None);
    let zones = register_vector(&mut k, &dir, "zones_utm", &testdata::zones_utm());
    let env = eval_pipe(&mut k, "load @s2 | clip @zones", &[("s2", &s2), ("zones", &zones)]);
    assert_eq!(env["ok"], json!(true), "raster clip failed: {env}");
    // Zones A+B tile the whole grid, so nothing is masked out: B04 count
    // stays 3032.
    let bands = env["stats"]["bands"].as_array().unwrap();
    let b04 = bands.iter().find(|b| b["name"] == "B04").unwrap();
    assert_eq!(b04["count"], json!(3032));
}

fn fallback_cmd() -> String {
    // The reference fallback worker ships in this repo (tools/). It needs
    // a Python interpreter with pyproj installed (the PROJ binding);
    // override the interpreter with GIS_KERNEL_TEST_PYTHON if `python3`
    // on PATH is not the right one.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let script = root.join("tools/proj_fallback.py");
    assert!(script.exists(), "fallback script missing at {}", script.display());
    let python = std::env::var("GIS_KERNEL_TEST_PYTHON").unwrap_or_else(|_| "python3".to_string());
    format!("{} {}", python, script.display())
}

#[test]
fn fallback_channel_for_unverified_crs_and_strict_release() {
    // One test owns the env var end-to-end (tests share a process).
    std::env::remove_var("GIS_KERNEL_PROJ_FALLBACK");
    let (mut k, dir) = kernel();
    let s2 = register_raster(&mut k, &dir, &testdata::s2_ll(), None);
    // Unconfigured fallback: explicit CRS_UNVERIFIED, never a silent
    // terrio substitution.
    let env = eval_pipe(&mut k, "load @s2 | reproject EPSG:32640 resample nearest", &[("s2", &s2)]);
    assert_eq!(env["ok"], json!(false), "unconfigured fallback must fail loudly: {env}");
    assert_eq!(env["error"]["code"], json!("CRS_UNVERIFIED"), "wrong error: {env}");

    std::env::set_var("GIS_KERNEL_PROJ_FALLBACK", fallback_cmd());
    // EPSG:32640 (UTM 40N) is not in the conformance table -> unverified.
    // Non-strict: automatic proj-fallback downgrade, envelope must say fallback-proj.
    let env = eval_pipe(&mut k, "load @s2 | reproject EPSG:32640 resample nearest", &[("s2", &s2)]);
    assert_eq!(env["ok"], json!(true), "fallback reproject failed: {env}");
    let caps = env["capabilities_used"].as_array().unwrap();
    assert!(
        caps.iter().any(|c| c["what"] == "crs:EPSG:32640" && c["state"] == "fallback-proj"),
        "envelope must record fallback-proj: {caps:?}"
    );
    // Strict without a permit: refused.
    let env = k.tool_eval(&json!({
        "pipe": "load @s2 | reproject EPSG:32640 resample nearest",
        "inputs": {"s2": s2}, "strict": true
    }));
    assert_eq!(env["ok"], json!(false), "strict fallback without release must fail: {env}");
    assert_eq!(env["error"]["code"], json!("CRS_UNVERIFIED"), "wrong error: {env}");
    // Strict with plan + permit (manual release): passes, still labelled.
    let plan = k.tool_plan(&json!({
        "pipe": "load @s2 | reproject EPSG:32640 resample nearest",
        "inputs": {"s2": s2}
    }));
    assert_eq!(plan["ok"], json!(true), "plan failed: {plan}");
    assert_eq!(plan["permit_required"], json!(true), "fallback plan must require a permit: {plan}");
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();
    let permit = k.review_approve(&json!({"plan_id": plan_id}))["permit"].as_str().unwrap().to_string();
    let env = k.tool_eval(&json!({"plan_id": plan_id, "permit": permit, "strict": true}));
    assert_eq!(env["ok"], json!(true), "strict fallback with release failed: {env}");
    let caps = env["capabilities_used"].as_array().unwrap();
    assert!(caps.iter().any(|c| c["state"] == "fallback-proj"), "caps: {caps:?}");
    std::env::remove_var("GIS_KERNEL_PROJ_FALLBACK");
}

#[test]
fn raster_export_roundtrip_keeps_bands() {
    let (mut k, dir) = kernel();
    let s2 = register_raster(&mut k, &dir, &testdata::s2_utm(), None);
    let to = dir.join("exported_ndvi.tif");
    // Produce an NDVI raster first (single band), then export it standalone.
    let env = eval_pipe(&mut k, "load @s2 | ndvi nir band:B08 red band:B04", &[("s2", &s2)]);
    assert_eq!(env["ok"], json!(true), "ndvi failed: {env}");
    let ndvi_handle = env["output"]["handle"].as_str().unwrap().to_string();
    let permit = k.review_approve(&json!({"export": {"handle": ndvi_handle, "to": to.to_string_lossy()}}))["permit"]
        .as_str()
        .unwrap()
        .to_string();
    let out = k.tool_export(&json!({
        "handle": ndvi_handle, "to": to.to_string_lossy(), "format": "geotiff", "permit": permit
    }));
    assert_eq!(out["ok"], json!(true), "raster export failed: {out}");
    let back = k.tool_inspect(&json!({"source": to.to_string_lossy()}));
    assert_eq!(back["ok"], json!(true), "re-inspect failed: {back}");
    assert_eq!(back["bands"][0]["name"], json!("NDVI"));
    assert_eq!(back["bands"][0]["stats"]["count"], json!(3007));
}
