//! Regression tests: clip / intersect / buffer on kilometre-scale
//! edges, the overlay counterpart of the spatial_join boundary
//! incident. Before the fix, the vertex-only lon/lat conversion
//! replaced long projected edges by chords: measured against GEOS,
//! clip at 5 km deviated
//! 392 mm from the true boundary (area rel err 1.2e-4), intersect
//! 196 mm, and the geodesic buffer's output moved 142 mm at 20 km.
//! After the fix every case measures <= 0.05 mm — the densification
//! design bound. The thresholds below sit ~20x above the measured
//! post-fix values and 1-2 orders of magnitude below the pre-fix
//! failures, so they pin the bug without flapping.
//!
//! Note the rectangle rings here start with the *vertical* edge:
//! chord deviation is orientation-dependent (a constant-easting edge
//! sags ~16x less than a constant-northing one), and the first
//! segment-length solver probed only the first longest edge — sizing
//! segments from a vertical edge left the horizontal ones with
//! 0.8 mm of residual sagitta. The solver now probes the
//! near-longest candidate set and takes the worst deviation; these
//! tests fail if that regresses.

use gis_kernel::geomutil;
use gis_kernel::kernel::Kernel;
use gis_kernel::ops;
use rustgis_data::raster::Crs;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, Value};
use serde_json::json;

fn set_crs(ds: &mut Dataset, epsg: u32) {
    if let Some(c) = Crs::from_epsg(epsg) {
        ds.held_in = c;
        ds.crs = Some(c);
    }
}

/// Rectangle ring starting with the vertical (constant-easting) edge —
/// see the module comment for why the start edge matters.
fn rect_v(x0: f64, y0: f64, x1: f64, y1: f64) -> Geometry {
    Geometry::Polygon(vec![vec![vec![
        Coord::new(x0, y0),
        Coord::new(x0, y1),
        Coord::new(x1, y1),
        Coord::new(x1, y0),
        Coord::new(x0, y0),
    ]]])
}

fn one_rect(name: &str, r: (f64, f64, f64, f64)) -> Dataset {
    let mut ds = Dataset::new(name, rustgis_data::GeometryType::Polygon, vec![Field::new("id", FieldType::Integer)]);
    set_crs(&mut ds, 32649);
    ds.push(Some(rect_v(r.0, r.1, r.2, r.3)), vec![Value::Int(1)]);
    ds
}

/// The same rectangle with every edge segmentised at `step` metres —
/// the "already dense" input the kernel's own densification must
/// converge to.
fn rect_segmentised(x0: f64, y0: f64, x1: f64, y1: f64, step: f64) -> Geometry {
    let corners = [(x0, y0), (x0, y1), (x1, y1), (x1, y0)];
    let mut ring = Vec::new();
    for i in 0..4 {
        let (ax, ay) = corners[i];
        let (bx, by) = corners[(i + 1) % 4];
        let len = ((bx - ax).powi(2) + (by - ay).powi(2)).sqrt();
        let n = (len / step).ceil() as usize;
        for j in 0..n {
            let t = j as f64 / n as f64;
            ring.push(Coord::new(ax + (bx - ax) * t, ay + (by - ay) * t));
        }
    }
    ring.push(ring[0]);
    Geometry::Polygon(vec![vec![ring]])
}

fn vertices(ds: &Dataset) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for r in ds.features.rows() {
        if let Some(Geometry::Polygon(polys)) = r.geometry() {
            for rings in polys {
                for ring in rings {
                    out.extend(ring.iter().map(|c| (c.x, c.y)));
                }
            }
        }
    }
    out
}

fn pt_seg_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let (wx, wy) = (p.0 - a.0, p.1 - a.1);
    let t = if vx * vx + vy * vy > 0.0 { ((wx * vx + wy * vy) / (vx * vx + vy * vy)).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dy) = (wx - t * vx, wy - t * vy);
    (dx * dx + dy * dy).sqrt()
}

/// Every output vertex must lie on the analytic rectangle's boundary
/// (all output edges run along input edges) to within `tol` metres.
fn assert_vertices_on_rect(ds: &Dataset, r: (f64, f64, f64, f64), tol: f64) {
    let sides = [
        ((r.0, r.1), (r.2, r.1)),
        ((r.2, r.1), (r.2, r.3)),
        ((r.2, r.3), (r.0, r.3)),
        ((r.0, r.3), (r.0, r.1)),
    ];
    let vs = vertices(ds);
    assert!(!vs.is_empty(), "output has no polygon vertices");
    for v in vs {
        let d = sides.iter().map(|&(a, b)| pt_seg_dist(v, a, b)).fold(f64::INFINITY, f64::min);
        assert!(d < tol, "vertex {v:?} is {d} m from the analytic boundary (tol {tol})");
    }
}

fn assert_area(ds: &Dataset, expected: f64, rel_tol: f64) {
    let area = geomutil::dataset_area_m2(ds).unwrap();
    let rel = (area - expected).abs() / expected;
    assert!(rel < rel_tol, "area {area} vs analytic {expected} (rel {rel}, tol {rel_tol})");
}

#[test]
fn clip_long_edges_match_analytic() {
    // 1 km subject, mask bottom edge a single 2 km segment.
    let subj = one_rect("subj", (600000.0, 2501000.0, 601000.0, 2502000.0));
    let mask = one_rect("mask", (599500.0, 2501500.0, 601500.0, 2502500.0));
    let out = ops::clip(&subj, &mask).unwrap();
    assert_area(&out.ds, 500_000.0, 1e-6);
    assert_vertices_on_rect(&out.ds, (600000.0, 2501500.0, 601000.0, 2502000.0), 1e-3);
    let path = out.path.expect("clip must record its densification path");
    assert!(path.inputs.iter().all(|i| i.densified), "both inputs densified: {:?}", path.envelope_json());
    assert_eq!(path.envelope_json()["residual_bound_m"], json!(5e-5));

    // 5 km subject, mask bottom edge a single 8 km segment.
    let subj = one_rect("subj", (600000.0, 2500000.0, 605000.0, 2505000.0));
    let mask = one_rect("mask", (598000.0, 2502500.0, 606000.0, 2507500.0));
    let out = ops::clip(&subj, &mask).unwrap();
    assert_area(&out.ds, 12_500_000.0, 1e-6);
    assert_vertices_on_rect(&out.ds, (600000.0, 2502500.0, 605000.0, 2505000.0), 1e-3);
}

#[test]
fn intersect_long_edges_match_analytic() {
    let a = one_rect("a", (600000.0, 2501000.0, 601000.0, 2502000.0));
    let b = one_rect("b", (600400.0, 2501400.0, 601400.0, 2502400.0));
    let out = ops::intersect(&a, &b).unwrap();
    assert_area(&out.ds, 360_000.0, 1e-6);
    assert_vertices_on_rect(&out.ds, (600400.0, 2501400.0, 601000.0, 2502000.0), 1e-3);

    let a = one_rect("a", (600000.0, 2500000.0, 605000.0, 2505000.0));
    let b = one_rect("b", (602000.0, 2502000.0, 607000.0, 2507000.0));
    let out = ops::intersect(&a, &b).unwrap();
    assert_area(&out.ds, 9_000_000.0, 1e-6);
    assert_vertices_on_rect(&out.ds, (602000.0, 2502000.0, 605000.0, 2505000.0), 1e-3);
    let path = out.path.expect("intersect must record its densification path");
    assert!(path.inputs.iter().all(|i| i.densified));
}

/// Buffer of the original long-edge polygon must agree with buffer
/// of the same polygon pre-segmentised at 25 m — the input
/// representation may not move the output (pre-fix it moved it by
/// 8 mm at 5 km and 142 mm at 20 km, growing with L^2).
#[test]
fn buffer_long_edges_representation_invariant() {
    for (name, r) in [
        ("5km", (600000.0, 2500000.0, 605000.0, 2505000.0)),
        ("20km", (600000.0, 2500000.0, 620000.0, 2520000.0)),
    ] {
        let orig = one_rect("sq", r);
        let mut seg = Dataset::new("sq_seg", rustgis_data::GeometryType::Polygon, vec![Field::new("id", FieldType::Integer)]);
        set_crs(&mut seg, 32649);
        seg.push(Some(rect_segmentised(r.0, r.1, r.2, r.3, 25.0)), vec![Value::Int(1)]);
        let a = ops::buffer(&orig, 100.0).unwrap();
        let b = ops::buffer(&seg, 100.0).unwrap();
        let (aa, ab) = (geomutil::dataset_area_m2(&a.ds).unwrap(), geomutil::dataset_area_m2(&b.ds).unwrap());
        let rel = (aa - ab).abs() / ab;
        assert!(rel < 1e-7, "{name}: buffer(orig) area {aa} vs buffer(seg) {ab} (rel {rel})");
        let path = a.path.expect("buffer must record its densification path");
        assert!(path.inputs[0].densified, "{name}: long-edge input must be densified");
    }
    // Sanity against the planar Steiner formula (loose: the geodesic
    // buffer legitimately differs from the UTM-planar value at the
    // 1e-4 scale; this only guards gross breakage).
    let sq = one_rect("sq", (600000.0, 2500000.0, 605000.0, 2505000.0));
    let out = ops::buffer(&sq, 100.0).unwrap();
    let steiner = 25_000_000.0 + 20_000.0 * 100.0 + std::f64::consts::PI * 100.0_f64.powi(2);
    assert_area(&out.ds, steiner, 2e-3);
}

// ------------------------------------------------------------ envelope

fn kernel() -> (Kernel, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("gis-kernel-fixci-{}", std::process::id()));
    let env_dir = dir.join("envelopes");
    std::fs::create_dir_all(&env_dir).unwrap();
    let mut k = Kernel::new();
    k.envelope_dir = env_dir;
    (k, dir)
}

fn register(k: &mut Kernel, dir: &std::path::Path, name: &str, ds: &Dataset) -> String {
    let path = dir.join(format!("{name}.gpkg"));
    let _ = std::fs::remove_file(&path);
    rustgis_data::io::write_path_in(ds, &path, ds.coord_crs()).unwrap();
    let out = k.tool_inspect(&json!({"source": path.to_string_lossy()}));
    assert_eq!(out["ok"], json!(true), "inspect failed: {out}");
    out["handle"].as_str().unwrap().to_string()
}

#[test]
fn envelope_records_path_for_clip_and_buffer() {
    let (mut k, dir) = kernel();
    let subj = register(&mut k, &dir, "subj", &one_rect("subj", (600000.0, 2500000.0, 605000.0, 2505000.0)));
    let mask = register(&mut k, &dir, "mask", &one_rect("mask", (598000.0, 2502500.0, 606000.0, 2507500.0)));
    let mut inputs = serde_json::Map::new();
    inputs.insert("a".into(), json!(subj));
    inputs.insert("b".into(), json!(mask));
    let env = k.tool_eval(&json!({"pipe": "load @a | clip @b", "inputs": inputs}));
    assert_eq!(env["ok"], json!(true), "clip eval failed: {env}");
    let stage = env["stages"].as_array().unwrap().iter().find(|s| s["op"] == json!("clip")).unwrap();
    assert_eq!(stage["path"]["densified"], json!(true), "clip stage path: {}", stage["path"]);
    assert_eq!(stage["path"]["residual_bound_m"], json!(5e-5));
    assert!(stage["path"]["segments_added"].as_u64().unwrap() > 0);

    let mut inputs = serde_json::Map::new();
    inputs.insert("a".into(), json!(subj));
    let env = k.tool_eval(&json!({"pipe": "load @a | buffer 100m", "inputs": inputs}));
    assert_eq!(env["ok"], json!(true), "buffer eval failed: {env}");
    let stage = env["stages"].as_array().unwrap().iter().find(|s| s["op"] == json!("buffer")).unwrap();
    assert_eq!(stage["path"]["densified"], json!(true), "buffer stage path: {}", stage["path"]);
    assert_eq!(stage["path"]["residual_bound_m"], json!(5e-5));
}
