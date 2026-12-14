use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
const SOURCE: &str = "examples/source.geojson";
const MASK: &str = "examples/mask.geojson";
const ZONES: &str = "examples/zones.geojson";
struct Case(PathBuf);
impl Case {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "gv-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn out(&self) -> PathBuf {
        self.0.join("result.gpkg")
    }
    fn run(&self, source: &str, mask: &str, zone: &str, epsg: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_geo-vector"))
            .args([source, mask, zone, epsg])
            .arg(self.out())
            .output()
            .unwrap()
    }
    fn poly(&self, name: &str, coords: &str) -> PathBuf {
        let file = self.0.join(name);
        fs::write(&file, format!(r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"label":"a"}},"geometry":{{"type":"Polygon","coordinates":[{coords}]}}}}]}}"#)).unwrap();
        file
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn ok(o: Output) -> String {
    assert!(o.status.success(), "{:?}", o);
    String::from_utf8(o.stdout).unwrap()
}
fn ogr(p: &Path) -> String {
    ok(Command::new("ogrinfo")
        .arg("-al")
        .arg(p)
        .output()
        .expect("install gdal-bin (ogrinfo) to run integration tests"))
}
#[test]
fn projected_overlay_with_attributes_and_area() {
    let d = Case::new("project");
    let s = ok(d.run(SOURCE, MASK, ZONES, "EPSG:3857"));
    assert!(s.contains(r#""source":2,"mask":1,"zones":2,"clipped":1,"features":2"#));
    let area: f64 = s
        .trim()
        .trim_end_matches('}')
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let r = 6378137f64;
    let y = |lat: f64| r * lat.to_radians().tan().asinh();
    let expected = r * 1f64.to_radians() * (y(1.5) - y(0.25));
    assert!((area / expected - 1.).abs() < 1e-10);
    let output = ogr(&d.out());
    for k in [
        "Feature Count: 2",
        "src_name (String) = 北园",
        "src_value (Integer) = 7",
        "zone_name (String) = west",
        "zone_name (String) = east",
        r#"ID["EPSG",3857]"#,
        "MULTIPOLYGON",
    ] {
        assert!(output.contains(k), "missing {k}: {output}");
    }
    assert!(!output.contains("excluded"));
}
#[test]
fn refuse_overwrite() {
    let d = Case::new("noclobber");
    fs::write(d.out(), b"keep").unwrap();
    let r = d.run(SOURCE, MASK, ZONES, "4326");
    assert_eq!(r.status.code(), Some(2));
    assert_eq!(fs::read(d.out()).unwrap(), b"keep");
}
#[test]
fn invalid_geometry() {
    let d = Case::new("invalid");
    let bad = d.poly("bad.geojson", "[[0,0],[1,1],[1,0],[0,1],[0,0]]");
    let r = d.run(bad.to_str().unwrap(), MASK, ZONES, "4326");
    assert_eq!(r.status.code(), Some(2));
    assert!(!d.out().exists());
}
#[test]
fn empty_intersection() {
    let d = Case::new("empty");
    let far = d.poly("far.geojson", "[[5,5],[6,5],[6,6],[5,6],[5,5]]");
    let s = ok(d.run(SOURCE, MASK, far.to_str().unwrap(), "4326"));
    assert!(s.contains(r#""features":0"#));
    assert!(ogr(&d.out()).contains("Feature Count: 0"));
}
#[test]
fn mixed_crs_roundtrip() {
    let d = Case::new("roundtrip");
    ok(d.run(SOURCE, MASK, ZONES, "3857"));
    let next = Case::new("second");
    let s = ok(next.run(d.out().to_str().unwrap(), MASK, ZONES, "4326"));
    let area: f64 = s
        .trim()
        .trim_end_matches('}')
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((area - 1.25).abs() < 1e-8);
}
#[test]
fn rejects_unknown_epsg() {
    let d = Case::new("unknown");
    assert_eq!(
        d.run(SOURCE, MASK, ZONES, "99999999").status.code(),
        Some(2)
    );
    assert!(!d.out().exists());
}

fn metric(s: &str, key: &str) -> f64 {
    let marker = format!("\"{key}\":");
    s.split_once(&marker)
        .unwrap_or_else(|| panic!("missing {key} in {s}"))
        .1
        .split([',', '}'])
        .next()
        .unwrap()
        .parse()
        .unwrap()
}
fn areas(s: &str, rows: usize, sum: f64, union: f64) {
    assert_eq!(metric(s, "features"), rows as f64);
    assert!(
        (metric(s, "sum_planar_area_crs_units_squared") - sum).abs() < 1e-10,
        "{s}"
    );
    assert!(
        (metric(s, "union_planar_area_crs_units_squared") - union).abs() < 1e-10,
        "{s}"
    );
}
fn rects(d: &Case, name: &str, boxes: &[[u32; 4]]) -> PathBuf {
    let file = d.0.join(name);
    let mut fields = Vec::new();
    for (id, [a, b, c, e]) in boxes.iter().enumerate() {
        fields.push(format!(r#"{{"type":"Feature","properties":{{"label":"{id}"}},"geometry":{{"type":"Polygon","coordinates":[[[{a},{b}],[{c},{b}],[{c},{e}],[{a},{e}],[{a},{b}]]]}}}}"#));
    }
    fs::write(
        &file,
        format!(
            r#"{{"type":"FeatureCollection","features":[{}]}}"#,
            fields.join(",")
        ),
    )
    .unwrap();
    file
}
#[test]
fn independent_integer_grid_oracle_partial_and_duplicate_overlap() {
    // Deliberately duplicate source and zones. Actual union is each covered cell once;
    // summation counts each intersecting source-zone pair, not duplicate masks.
    let d = Case::new("oracle");
    let source = [[0, 0, 5, 6], [3, 0, 9, 5], [0, 0, 5, 6]];
    let masks = [[1, 1, 8, 6], [2, 2, 8, 6]];
    let zones = [[1, 0, 5, 5], [3, 1, 8, 6], [1, 0, 5, 5]];
    let mut total = 0;
    let mut union = 0;
    let mut pairs = std::collections::BTreeSet::new();
    for x in 0..10 {
        for y in 0..7 {
            let hit = |[a, b, c, d]: &[u32; 4]| *a <= x && x < *c && *b <= y && y < *d;
            if !masks.iter().any(hit) {
                continue;
            }
            let mut covered = false;
            for (i, s) in source.iter().enumerate().filter(|(_, g)| hit(g)) {
                for (j, z) in zones.iter().enumerate().filter(|(_, g)| hit(g)) {
                    assert!(hit(s) && hit(z));
                    pairs.insert((i, j));
                    total += 1;
                    covered = true;
                }
            }
            if covered {
                union += 1;
            }
        }
    }
    assert!(total > union);
    let r = ok(d.run(
        rects(&d, "s.geojson", &source).to_str().unwrap(),
        rects(&d, "m.geojson", &masks).to_str().unwrap(),
        rects(&d, "z.geojson", &zones).to_str().unwrap(),
        "4326",
    ));
    areas(&r, pairs.len(), total as f64, union as f64);
    assert!(
        r.contains(r#""area_caveat":"angular_not_ground_area""#)
            && r.contains(r#""axis_unit":"degree""#)
    );
    assert!(!r.contains("metres_per_unit"));
}
#[test]
fn holes_and_duplicate_zones() {
    let d = Case::new("holes");
    let hole = d.poly(
        "hole.geojson",
        "[[0,0],[4,0],[4,4],[0,4],[0,0]],[[1,1],[1,3],[3,3],[3,1],[1,1]]",
    );
    let mask = rects(&d, "mask.geojson", &[[0, 0, 4, 4]]);
    let duplicate = rects(&d, "zones.geojson", &[[0, 0, 4, 4], [0, 0, 4, 4]]);
    let r = ok(d.run(
        hole.to_str().unwrap(),
        mask.to_str().unwrap(),
        duplicate.to_str().unwrap(),
        "4326",
    ));
    areas(&r, 2, 24., 12.);
}
#[test]
fn ignores_pure_point_and_edge_contacts() {
    for coords in [
        "[[2,0],[3,0],[3,1],[2,1],[2,0]]",
        "[[2,2],[3,2],[3,3],[2,3],[2,2]]",
    ] {
        let d = Case::new("contacts");
        let contact = d.poly("contact.geojson", coords);
        let r = ok(d.run(SOURCE, contact.to_str().unwrap(), ZONES, "4326"));
        areas(&r, 0, 0., 0.);
        assert_eq!(metric(&r, "clipped"), 0.);
        assert!(ogr(&d.out()).contains("Feature Count: 0"));
    }
}
#[test]
fn mixed_surface_and_contact_keeps_only_positive_area() {
    for (mask, zones) in [(MASK, ZONES), (SOURCE, MASK)] {
        let d = Case::new("mixed");
        let p = d.0.join("mixed.geojson");
        fs::write(&p,r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"combined"},"geometry":{"type":"MultiPolygon","coordinates":[[[[0,0],[1,0],[1,1],[0,1],[0,0]]],[[[1.5,0],[2,0],[2,1],[1.5,1],[1.5,0]]]]}}]}"#).unwrap();
        let r = ok(d.run(p.to_str().unwrap(), mask, zones, "4326"));
        areas(&r, 1, 0.375, 0.375);
        let text = ogr(&d.out());
        assert!(text.contains("src_name (String) = combined"));
        assert!(text.contains("MULTIPOLYGON") && !text.contains("GEOMETRYCOLLECTION"));
    }
}
#[test]
fn rejects_non_horizontal_epsg() {
    for epsg in ["4978", "4979"] {
        let d = Case::new("axes");
        let r = d.run(SOURCE, MASK, ZONES, epsg);
        assert_eq!(r.status.code(), Some(2));
        assert!(!d.out().exists());
    }
}
#[test]
fn no_stale_sidecar_is_reused() {
    let d = Case::new("sidecar");
    let wal = d.0.join("result.gpkg-wal");
    fs::write(&wal, b"keep").unwrap();
    let r = d.run(SOURCE, MASK, ZONES, "3857");
    assert_eq!(r.status.code(), Some(2));
    assert!(!d.out().exists());
    assert_eq!(fs::read(wal).unwrap(), b"keep");
}

#[test]
fn rejects_angular_outliers_and_unresolved_dateline() {
    for coords in [
        "[[0,190],[1,190],[1,191],[0,191],[0,190]]",
        "[[-179,-1],[179,-1],[179,1],[-179,1],[-179,-1]]",
    ] {
        let d = Case::new("bounds");
        let p = d.poly("bad.geojson", coords);
        let r = d.run(p.to_str().unwrap(), MASK, ZONES, "4326");
        assert_eq!(r.status.code(), Some(2), "{r:?}");
        assert!(!d.out().exists());
    }
}
#[test]
fn validates_longitude_as_longitude_and_reports_distortion() {
    let d = Case::new("axis");
    let p = d.poly(
        "city.geojson",
        "[[113,22],[114,22],[114,23],[113,23],[113,22]]",
    );
    let p = p.to_str().unwrap();
    let r = ok(d.run(p, p, p, "3857"));
    assert!(
        r.contains(r#""axis_unit":"metre""#)
            && r.contains(r#""area_caveat":"web_mercator_distortion""#)
    );
    assert_eq!(metric(&r, "metres_per_unit"), 1.);
    let expected = 6378137f64.powi(2)
        * 1f64.to_radians()
        * (23f64.to_radians().tan().asinh() - 22f64.to_radians().tan().asinh());
    assert!((metric(&r, "union_planar_area_crs_units_squared") / expected - 1.).abs() < 1e-10);
}
