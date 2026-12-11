//! mkfixtures: generate the fixture files into fixtures/.
//! Projected fixtures are written through rustgis-data itself (GeoPackage,
//! so the CRS is stored in the file); lon/lat fixtures are written as plain
//! GeoJSON text. Usage: mkfixtures [out-dir]

use gis_kernel::testdata;
use std::path::PathBuf;

fn square_ring(x0: f64, y0: f64, x1: f64, y1: f64) -> String {
    format!("[[{x0},{y0}],[{x1},{y0}],[{x1},{y1}],[{x0},{y1}],[{x0},{y0}]]")
}

fn feature_collection(features: &[String]) -> String {
    format!("{{\"type\":\"FeatureCollection\",\"features\":[{}]}}", features.join(","))
}

fn polygon_feature(ring: &str, props: &str) -> String {
    format!("{{\"type\":\"Feature\",\"geometry\":{{\"type\":\"Polygon\",\"coordinates\":[{ring}]}},\"properties\":{props}}}")
}

fn main() {
    let out = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("fixtures"));
    std::fs::create_dir_all(&out).expect("create fixtures dir");

    // Raster fixtures via the kernel's GeoTIFF writer.
    for r in [testdata::s2_utm(), testdata::s2_ll(), testdata::classes_utm()] {
        let path = out.join(format!("{}.tif", r.name));
        let _ = std::fs::remove_file(&path);
        match gis_kernel::raster::write_geotiff(&r, &path) {
            Ok(n) => println!("WROTE {} bytes={n}", path.display()),
            Err(e) => {
                eprintln!("FAILED {}: {}", r.name, e.detail);
                std::process::exit(1);
            }
        }
    }

    // Projected fixtures via rustgis-data's own writer (CRS stored in file).
    for (name, ds) in [
        ("parcels_utm", testdata::parcels_utm()),
        ("aoi_utm", testdata::aoi_utm()),
        ("zones_utm", testdata::zones_utm()),
        ("zones_a_utm", testdata::zones_a_utm()),
    ] {
        let path = out.join(format!("{name}.gpkg"));
        let _ = std::fs::remove_file(&path);
        match rustgis_data::io::write_path_in(&ds, &path, ds.coord_crs()) {
            Ok(left) => println!("WROTE {} left_out={left}", path.display()),
            Err(e) => {
                eprintln!("FAILED {name}: {e}");
                std::process::exit(1);
            }
        }
    }

    // Lon/lat GeoJSON fixtures as text.
    let parcels_ll = feature_collection(&[
        polygon_feature(&square_ring(0.0, 0.0, 0.02, 0.02), "{\"pname\":\"A\",\"pop\":10}"),
        polygon_feature(&square_ring(0.01, 0.01, 0.03, 0.03), "{\"pname\":\"B\",\"pop\":20}"),
    ]);
    let aoi_ll = feature_collection(&[polygon_feature(
        &square_ring(0.005, 0.005, 0.025, 0.025),
        "{\"aname\":\"AOI\"}",
    )]);
    let zones = feature_collection(&[
        polygon_feature(&square_ring(-0.01, -0.01, 0.01, 0.01), "{\"zname\":\"Z1\",\"pop\":100}"),
        polygon_feature(&square_ring(0.02, 0.02, 0.04, 0.04), "{\"zname\":\"Z2\",\"pop\":200}"),
    ]);
    let points = feature_collection(&[
        "{\"type\":\"Feature\",\"geometry\":{\"type\":\"Point\",\"coordinates\":[0,0]},\"properties\":{\"pname\":\"P1\"}}".to_string(),
        "{\"type\":\"Feature\",\"geometry\":{\"type\":\"Point\",\"coordinates\":[0.03,0.03]},\"properties\":{\"pname\":\"P2\"}}".to_string(),
        "{\"type\":\"Feature\",\"geometry\":{\"type\":\"Point\",\"coordinates\":[0.1,0.1]},\"properties\":{\"pname\":\"P3\"}}".to_string(),
    ]);
    let bowtie = feature_collection(&[polygon_feature(
        "[[0,0],[0.02,0.02],[0.02,0],[0,0.02],[0,0]]",
        "{\"name\":\"BOW\"}",
    )]);
    for (name, text) in [
        ("parcels_ll", parcels_ll),
        ("aoi_ll", aoi_ll),
        ("zones_ll", zones),
        ("points_ll", points),
        ("bowtie_ll", bowtie),
    ] {
        let path = out.join(format!("{name}.geojson"));
        std::fs::write(&path, text).expect("write geojson fixture");
        println!("WROTE {}", path.display());
    }
}
