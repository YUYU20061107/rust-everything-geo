//! Integration tests: operators (positive), gates (negative injections),
//! policy (permit discipline), transactions (rollback), schema budget.
//! Datasets are built in code via gis_kernel::testdata; file flows use a
//! per-test temp directory.

use gis_kernel::kernel::Kernel;
use gis_kernel::testdata;
use serde_json::{json, Value as Json};
use std::path::PathBuf;

fn kernel() -> (Kernel, PathBuf) {
    let dir = std::env::temp_dir().join(format!("gis-kernel-test-{}", std::process::id()));
    let env_dir = dir.join("envelopes");
    std::fs::create_dir_all(&env_dir).unwrap();
    let mut k = Kernel::new();
    k.envelope_dir = env_dir;
    (k, dir)
}

/// Register a dataset by way of a GeoJSON/GPKG file written through
/// rustgis-data itself — inspect only accepts paths/handles, by design.
fn register_via_file(k: &mut Kernel, dir: &std::path::Path, name: &str, ds: &rustgis_data::Dataset) -> String {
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

fn out_summary(env: &Json) -> &Json {
    &env["output"]["summary"]
}

#[test]
fn buffer_positive_matches_analytic_area() {
    let (mut k, dir) = kernel();
    let parcels = register_via_file(&mut k, &dir, "parcels", &testdata::parcels_utm());
    // The gpkg roundtrip must preserve EPSG:32649.
    let insp = k.tool_inspect(&json!({"source": parcels}));
    assert_eq!(insp["crs"]["epsg"], json!(32649), "gpkg roundtrip lost the CRS: {insp}");
    let env = eval_pipe(&mut k, "load @in | buffer 500m", &[("in", &parcels)]);
    assert_eq!(env["ok"], json!(true), "buffer eval failed: {env}");
    // Analytic: each square 2000x2000 buffered by 500 m:
    // area + perimeter*d + pi*d^2 = 4e6 + 8000*500 + pi*250000 = 8,785,398.16
    // Two features -> 17,570,796.3 m2. Kernel area comes from the envelope's
    // verify detail; recompute here from the output summary's bbox-free path:
    // use a verify units call on the output handle.
    let out_handle = env["output"]["handle"].as_str().unwrap().to_string();
    let v = k.tool_verify(&json!({"handle": out_handle, "gates": ["units"]}));
    let detail = v["passed"].as_array().unwrap();
    assert!(!detail.is_empty());
    // Pull the recomputed area out of the units gate detail via a second,
    // direct route: run buffer through the lib and measure with geomutil.
    let ds = testdata::parcels_utm();
    let out = gis_kernel::ops::buffer(&ds, 500.0).unwrap();
    let area = gis_kernel::geomutil::dataset_area_m2(&out.ds).unwrap();
    let expected = 2.0 * (4_000_000.0 + 8000.0 * 500.0 + std::f64::consts::PI * 250_000.0);
    let rel = (area - expected).abs() / expected;
    assert!(rel < 0.02, "buffer area {area} vs analytic {expected} (rel {rel})");
    let _ = out_summary;
}

#[test]
fn clip_positive_matches_analytic_area() {
    let (mut k, dir) = kernel();
    let parcels = register_via_file(&mut k, &dir, "parcels_ll", &testdata::parcels_ll());
    let aoi = register_via_file(&mut k, &dir, "aoi_ll", &testdata::aoi_ll());
    let env = eval_pipe(&mut k, "load @in | clip @aoi", &[("in", &parcels), ("aoi", &aoi)]);
    assert_eq!(env["ok"], json!(true), "clip eval failed: {env}");
    let out_handle = env["output"]["handle"].as_str().unwrap().to_string();
    // Recompute the native area from a direct lib run for the numeric check.
    let out = gis_kernel::ops::clip(&testdata::parcels_ll(), &testdata::aoi_ll()).unwrap();
    let area = gis_kernel::geomutil::dataset_area_native(&out.ds);
    // A∩AOI = (0.005..0.02)^2 = 2.25e-4; B∩AOI = (0.01..0.025)^2 = 2.25e-4.
    let expected = 4.5e-4;
    let rel = (area - expected).abs() / expected;
    assert!(rel < 0.005, "clip area {area} vs analytic {expected} (rel {rel})");
    assert_eq!(out.ds.features.len(), 2);
    let _ = out_handle;
}

#[test]
fn intersect_positive_fields_and_area() {
    let out = gis_kernel::ops::intersect(&testdata::parcels_ll(), &testdata::aoi_ll()).unwrap();
    let area = gis_kernel::geomutil::dataset_area_native(&out.ds);
    let expected = 4.5e-4;
    assert!((area - expected).abs() / expected < 0.005, "intersect area {area} vs {expected}");
    let names: Vec<&str> = out.ds.fields.iter().map(|f| f.name.as_str()).collect();
    assert!(names.iter().any(|n| n.eq_ignore_ascii_case("pname")), "fields {names:?}");
    assert!(names.iter().any(|n| n.eq_ignore_ascii_case("aname")), "fields {names:?}");
}

#[test]
fn spatial_join_positive_agg_values() {
    let out = gis_kernel::ops::spatial_join(&testdata::points_ll(), &testdata::zones_ll(), "within", Some(("pop", "sum"))).unwrap();
    // Find the joined pop field (prefix join_) and check per-point values.
    let idx = out
        .ds
        .fields
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case("join_pop"))
        .expect("join_pop field exists");
    let mut got: Vec<Option<f64>> = Vec::new();
    for row in out.ds.features.rows() {
        got.push(row.value(idx).as_f64());
    }
    assert_eq!(got, vec![Some(100.0), Some(200.0), None], "joined pop values");
}

#[test]
fn crs_mismatch_injection_is_blocked() {
    let (mut k, dir) = kernel();
    let utm = register_via_file(&mut k, &dir, "parcels_utm", &testdata::parcels_utm());
    let ll = register_via_file(&mut k, &dir, "aoi_ll2", &testdata::aoi_ll());
    let env = eval_pipe(&mut k, "load @in | clip @aoi", &[("in", &utm), ("aoi", &ll)]);
    assert_eq!(env["ok"], json!(false), "mismatched CRS pipe must fail: {env}");
    assert_eq!(env["error"]["code"], json!("CRS_MISMATCH"), "{env}");
    // Silent-failure accounting: this injection produced no ok:true.
    assert!(env.get("output").is_none() || env["output"].is_null());
}

#[test]
fn invalid_geometry_injection_is_blocked() {
    let (mut k, dir) = kernel();
    let bow = register_via_file(&mut k, &dir, "bowtie", &testdata::bowtie_ll());
    let v = k.tool_verify(&json!({"handle": bow, "gates": ["topology"]}));
    assert_eq!(v["ok"], json!(false), "bowtie must fail the topology gate: {v}");
    assert_eq!(v["failed"][0]["code"], json!("GEOM_INVALID"));
    // And it must not flow through eval either (load-stage input gates).
    let env = eval_pipe(&mut k, "load @in | buffer 100m", &[("in", &bow)]);
    assert_eq!(env["ok"], json!(false), "{env}");
    assert_eq!(env["error"]["code"], json!("GEOM_INVALID"), "{env}");
}

#[test]
fn permit_discipline_for_export() {
    let (mut k, dir) = kernel();
    let parcels = register_via_file(&mut k, &dir, "parcels_p", &testdata::parcels_ll());
    let target = dir.join("out.gpkg");
    let target_s = target.to_string_lossy().to_string();
    // 1) No permit -> rejected and logged.
    let r = k.tool_export(&json!({"handle": parcels, "to": target_s, "format": "gpkg"}));
    assert_eq!(r["ok"], json!(false));
    assert_eq!(r["error"]["code"], json!("PERMIT_REQUIRED"));
    assert!(!target.exists(), "no file may be written without a permit");
    // 2) Permit bound to a different target -> invalid.
    let other = dir.join("other.gpkg").to_string_lossy().to_string();
    let ap = k.review_approve(&json!({"export": {"handle": parcels, "to": other}}));
    let wrong_permit = ap["permit"].as_str().unwrap().to_string();
    let r = k.tool_export(&json!({"handle": parcels, "to": target_s, "format": "gpkg", "permit": wrong_permit}));
    assert_eq!(r["error"]["code"], json!("PERMIT_INVALID"), "{r}");
    // 3) Correct permit -> success; reuse -> PERMIT_USED.
    let ap = k.review_approve(&json!({"export": {"handle": parcels, "to": target_s}}));
    let permit = ap["permit"].as_str().unwrap().to_string();
    let r = k.tool_export(&json!({"handle": parcels, "to": target_s, "format": "gpkg", "permit": permit}));
    assert_eq!(r["ok"], json!(true), "export with permit failed: {r}");
    assert!(target.exists());
    let r = k.tool_export(&json!({"handle": parcels, "to": target_s, "format": "gpkg", "permit": permit}));
    assert_eq!(r["error"]["code"], json!("PERMIT_USED"), "{r}");
    // Audit log recorded the rejection.
    assert!(k.audit_log().iter().any(|e| e["event"] == json!("permit_missing")));
}

#[test]
fn plan_eval_export_flow_and_permit_single_use() {
    let (mut k, dir) = kernel();
    let parcels = register_via_file(&mut k, &dir, "parcels_f", &testdata::parcels_ll());
    let target = dir.join("flow.fgb");
    let target_s = target.to_string_lossy().to_string();
    let pipe = format!("load @in | buffer 100m | export to {target_s}");
    let plan = k.tool_plan(&json!({"pipe": pipe, "inputs": {"in": parcels}}));
    assert_eq!(plan["ok"], json!(true), "{plan}");
    assert_eq!(plan["permit_required"], json!(true));
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();
    // eval without permit -> PERMIT_REQUIRED
    let r = k.tool_eval(&json!({"plan_id": plan_id}));
    assert_eq!(r["error"]["code"], json!("PERMIT_REQUIRED"), "{r}");
    assert!(!target.exists());
    // approve -> eval with permit -> file exists, envelope ok
    let ap = k.review_approve(&json!({"plan_id": plan_id}));
    let permit = ap["permit"].as_str().unwrap().to_string();
    let env = k.tool_eval(&json!({"plan_id": plan_id, "permit": permit}));
    assert_eq!(env["ok"], json!(true), "planned export eval failed: {env}");
    assert!(target.exists());
    assert!(env["output"]["file"]["fingerprint"].as_str().unwrap().starts_with("sha256:"));
    // permit reuse -> PERMIT_USED
    let r = k.tool_eval(&json!({"plan_id": plan_id, "permit": permit}));
    assert_eq!(r["error"]["code"], json!("PERMIT_USED"), "{r}");
}

#[test]
fn failed_pipe_rolls_back() {
    let (mut k, dir) = kernel();
    let utm = register_via_file(&mut k, &dir, "parcels_rb", &testdata::parcels_utm());
    let ll = register_via_file(&mut k, &dir, "aoi_rb", &testdata::aoi_ll());
    let before = k.dataset_count();
    // Stage 1 (buffer) succeeds; stage 2 (clip, mismatched CRS) fails.
    let env = eval_pipe(
        &mut k,
        "load @in | buffer 500m as buf | clip @aoi",
        &[("in", &utm), ("aoi", &ll)],
    );
    assert_eq!(env["ok"], json!(false), "{env}");
    assert_eq!(env["error"]["code"], json!("CRS_MISMATCH"));
    assert_eq!(env["error"]["stage"], json!(2));
    // Rollback: no intermediate or output dataset was registered.
    assert_eq!(k.dataset_count(), before, "failed pipe leaked datasets");
    // And the kernel still works afterwards.
    let ok = eval_pipe(&mut k, "load @in | buffer 500m", &[("in", &utm)]);
    assert_eq!(ok["ok"], json!(true), "{ok}");
}

#[test]
fn selector_errors_are_explicit() {
    // Ambiguous field: two fields differing only by case.
    let mut ds = testdata::parcels_ll();
    ds.fields.push(rustgis_data::Field::new("POP", rustgis_data::FieldType::Double));
    let r = Kernel::resolve_field(&ds, "pop");
    assert!(r.is_err());
    assert_eq!(r.unwrap_err().code, "SELECTOR_AMBIGUOUS");
    // Missing field.
    let r = Kernel::resolve_field(&testdata::parcels_ll(), "nope");
    assert_eq!(r.unwrap_err().code, "SELECTOR_NOT_FOUND");
    // Missing input name in a pipe.
    let (mut k, dir) = kernel();
    let parcels = register_via_file(&mut k, &dir, "parcels_s", &testdata::parcels_ll());
    let env = eval_pipe(&mut k, "load @in | clip @ghost", &[("in", &parcels)]);
    assert_eq!(env["error"]["code"], json!("SELECTOR_NOT_FOUND"), "{env}");
}

#[test]
fn verify_raster_gates_are_not_supported_not_faked() {
    let (mut k, dir) = kernel();
    let parcels = register_via_file(&mut k, &dir, "parcels_v", &testdata::parcels_ll());
    let v = k.tool_verify(&json!({"handle": parcels}));
    assert_eq!(v["ok"], json!(true), "{v}");
    let ns: Vec<&str> = v["not_supported"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert_eq!(ns, vec!["nodata", "resample", "extent"], "{v}");
    let passed: Vec<&str> = v["passed"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert!(passed.contains(&"crs") && passed.contains(&"topology") && passed.contains(&"units"), "{v}");
}

#[test]
fn schema_budget_within_1200_tokens() {
    let list = gis_kernel::tools_list();
    let tokens = gis_kernel::approx_tokens(&list);
    assert!(tokens <= 1200, "tools/list approx tokens {tokens} exceeds the 1200 budget");
}

#[test]
fn inspect_expect_epsg_mismatch_refused() {
    let (mut k, dir) = kernel();
    let path = dir.join("parcels_x.gpkg");
    let ds = testdata::parcels_ll();
    rustgis_data::io::write_path_in(&ds, &path, ds.coord_crs()).unwrap();
    let r = k.tool_inspect(&json!({"source": path.to_string_lossy(), "expect_epsg": 3857}));
    assert_eq!(r["ok"], json!(false));
    assert_eq!(r["error"]["code"], json!("CRS_MISMATCH"), "{r}");
    assert_eq!(k.dataset_count(), 0, "mislabeled dataset must not be registered");
}
