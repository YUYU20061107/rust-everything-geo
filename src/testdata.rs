//! Deterministic test fixtures, shared by `mkfixtures`, the integration
//! tests and the eval harness. All geometries are axis-aligned squares with
//! analytically known areas, so operator results can be checked against
//! hand-computed answers (the oracle of first resort).

use rustgis_data::raster::Crs;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, Value};

fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Geometry {
    Geometry::Polygon(vec![vec![vec![
        Coord::new(x0, y0),
        Coord::new(x1, y0),
        Coord::new(x1, y1),
        Coord::new(x0, y1),
        Coord::new(x0, y0),
    ]]])
}

fn set_crs(ds: &mut Dataset, epsg: u32) {
    if let Some(c) = Crs::from_epsg(epsg) {
        ds.held_in = c;
        ds.crs = Some(c);
    }
}

/// Parcels in UTM 49N (EPSG:32649), plane metres:
/// A = (0,0)-(2000,2000) pop 10; B = (1000,1000)-(3000,3000) pop 20.
pub fn parcels_utm() -> Dataset {
    let mut ds = Dataset::new(
        "parcels",
        rustgis_data::GeometryType::Polygon,
        vec![Field::new("name", FieldType::Text), Field::new("pop", FieldType::Double)],
    );
    set_crs(&mut ds, 32649);
    ds.push(Some(square(0.0, 0.0, 2000.0, 2000.0)), vec![Value::Text("A".into()), Value::Float(10.0)]);
    ds.push(Some(square(1000.0, 1000.0, 3000.0, 3000.0)), vec![Value::Text("B".into()), Value::Float(20.0)]);
    ds
}

/// AOI in UTM 49N: (500,500)-(2500,2500).
pub fn aoi_utm() -> Dataset {
    let mut ds = Dataset::new(
        "aoi",
        rustgis_data::GeometryType::Polygon,
        vec![Field::new("aname", FieldType::Text)],
    );
    set_crs(&mut ds, 32649);
    ds.push(Some(square(500.0, 500.0, 2500.0, 2500.0)), vec![Value::Text("AOI".into())]);
    ds
}

/// Parcels in lon/lat: A = (0,0)-(0.02,0.02); B = (0.01,0.01)-(0.03,0.03).
pub fn parcels_ll() -> Dataset {
    let mut ds = Dataset::new(
        "parcels_ll",
        rustgis_data::GeometryType::Polygon,
        vec![Field::new("pname", FieldType::Text), Field::new("pop", FieldType::Double)],
    );
    ds.push(Some(square(0.0, 0.0, 0.02, 0.02)), vec![Value::Text("A".into()), Value::Float(10.0)]);
    ds.push(Some(square(0.01, 0.01, 0.03, 0.03)), vec![Value::Text("B".into()), Value::Float(20.0)]);
    ds
}

/// AOI in lon/lat: (0.005,0.005)-(0.025,0.025).
pub fn aoi_ll() -> Dataset {
    let mut ds = Dataset::new(
        "aoi_ll",
        rustgis_data::GeometryType::Polygon,
        vec![Field::new("aname", FieldType::Text)],
    );
    ds.push(Some(square(0.005, 0.005, 0.025, 0.025)), vec![Value::Text("AOI".into())]);
    ds
}

/// Zones in lon/lat: Z1 = (-0.01,-0.01)-(0.01,0.01) pop 100;
/// Z2 = (0.02,0.02)-(0.04,0.04) pop 200.
pub fn zones_ll() -> Dataset {
    let mut ds = Dataset::new(
        "zones",
        rustgis_data::GeometryType::Polygon,
        vec![Field::new("zname", FieldType::Text), Field::new("pop", FieldType::Double)],
    );
    ds.push(Some(square(-0.01, -0.01, 0.01, 0.01)), vec![Value::Text("Z1".into()), Value::Float(100.0)]);
    ds.push(Some(square(0.02, 0.02, 0.04, 0.04)), vec![Value::Text("Z2".into()), Value::Float(200.0)]);
    ds
}

/// Points in lon/lat: P1 (0,0) in Z1; P2 (0.03,0.03) in Z2; P3 (0.1,0.1) in none.
pub fn points_ll() -> Dataset {
    let mut ds = Dataset::new(
        "points",
        rustgis_data::GeometryType::Point,
        vec![Field::new("pname", FieldType::Text)],
    );
    for (name, x, y) in [("P1", 0.0, 0.0), ("P2", 0.03, 0.03), ("P3", 0.1, 0.1)] {
        ds.push(Some(Geometry::Point(Coord::new(x, y))), vec![Value::Text(name.into())]);
    }
    ds
}

/// Zones in UTM 49N over the s2_utm raster grid: A covers columns 0..32,
/// B columns 32..64 of the 64x48 / 30 m grid at origin (695520, 2505600).
pub fn zones_utm() -> Dataset {
    let mut ds = Dataset::new(
        "zones_utm",
        rustgis_data::GeometryType::Polygon,
        vec![Field::new("zone_id", FieldType::Text)],
    );
    set_crs(&mut ds, 32649);
    ds.push(
        Some(square(695_520.0, 2_504_160.0, 696_480.0, 2_505_600.0)),
        vec![Value::Text("A".into())],
    );
    ds.push(
        Some(square(696_480.0, 2_504_160.0, 697_440.0, 2_505_600.0)),
        vec![Value::Text("B".into())],
    );
    ds
}

/// Zone A alone (left half of the s2_utm grid), for the raster-clip eval.
pub fn zones_a_utm() -> Dataset {
    let mut ds = Dataset::new(
        "zones_a_utm",
        rustgis_data::GeometryType::Polygon,
        vec![Field::new("zone_id", FieldType::Text)],
    );
    set_crs(&mut ds, 32649);
    ds.push(
        Some(square(695_520.0, 2_504_160.0, 696_480.0, 2_505_600.0)),
        vec![Value::Text("A".into())],
    );
    ds
}

// --------------------------- raster fixtures ---------------------------

use crate::raster::{BandData, RasterData};
use rustgis_data::raster::GeoTransform;

/// The shared two-class scene: left half vegetation (red 2000, nir 8000,
/// NDVI exactly 0.6), right half water (red 1500, nir 1200, NDVI -1/9).
/// Nodata (0) rectangles: B08 rows 5..10 x cols 5..10, B04 rows 40..44 x
/// cols 40..50 — the analytic zonal/ndvi expectations in the tests and
/// the eval harness are computed from these constants.
pub fn s2_scene_bands() -> (Vec<f32>, Vec<f32>) {
    let (w, h) = (64usize, 48usize);
    let mut red = vec![0f32; w * h];
    let mut nir = vec![0f32; w * h];
    for row in 0..h {
        for col in 0..w {
            let i = row * w + col;
            if col < 32 {
                red[i] = 2000.0;
                nir[i] = 8000.0;
            } else {
                red[i] = 1500.0;
                nir[i] = 1200.0;
            }
        }
    }
    for row in 5..10 {
        for col in 5..10 {
            nir[row * w + col] = 0.0;
        }
    }
    for row in 40..44 {
        for col in 40..50 {
            red[row * w + col] = 0.0;
        }
    }
    (red, nir)
}

fn s2_raster(name: &str, transform: GeoTransform, epsg: u16, data_type: &str) -> RasterData {
    let (red, nir) = s2_scene_bands();
    let mut r = RasterData {
        name: name.into(),
        width: 64,
        height: 48,
        bands: vec![
            BandData { name: "B04".into(), data: red },
            BandData { name: "B08".into(), data: nir },
        ],
        transform,
        epsg,
        nodata: Some(0.0),
        data_kind: "continuous".into(),
        data_type: data_type.into(),
        claimed: Vec::new(),
        last_resample: None,
    };
    r.refresh_claimed();
    r
}

/// The scene on a UTM 49N grid: origin (695520, 2505600), 30 m pixels.
pub fn s2_utm() -> RasterData {
    s2_raster(
        "s2_utm",
        GeoTransform { origin_x: 695_520.0, origin_y: 2_505_600.0, pixel_width: 30.0, pixel_height: -30.0 },
        32649,
        "UInt16",
    )
}

/// The same scene on a lon/lat grid: origin (113.20, 22.75), 0.00027 deg.
pub fn s2_ll() -> RasterData {
    s2_raster(
        "s2_ll",
        GeoTransform { origin_x: 113.20, origin_y: 22.75, pixel_width: 0.00027, pixel_height: -0.00027 },
        4326,
        "UInt16",
    )
}

/// A categorical raster: 32x24, one band "LULC", quadrant classes 1..4,
/// nodata 255 (a few pixels set to it), UTM grid at 60 m.
pub fn classes_utm() -> RasterData {
    let (w, h) = (32usize, 24usize);
    let mut data = vec![0f32; w * h];
    for row in 0..h {
        for col in 0..w {
            let class = match (col < 16, row < 12) {
                (true, true) => 1.0,
                (false, true) => 2.0,
                (true, false) => 3.0,
                (false, false) => 4.0,
            };
            data[row * w + col] = class;
        }
    }
    data[0] = 255.0;
    data[13 * w + 20] = 255.0;
    let mut r = RasterData {
        name: "classes_utm".into(),
        width: 32,
        height: 24,
        bands: vec![BandData { name: "LULC".into(), data }],
        transform: GeoTransform { origin_x: 695_520.0, origin_y: 2_505_600.0, pixel_width: 60.0, pixel_height: -60.0 },
        epsg: 32649,
        nodata: Some(255.0),
        data_kind: "categorical".into(),
        data_type: "UInt8".into(),
        claimed: Vec::new(),
        last_resample: None,
    };
    r.refresh_claimed();
    r
}

/// A self-intersecting "bowtie" polygon: the topology gate must refuse it.
pub fn bowtie_ll() -> Dataset {
    let mut ds = Dataset::new(
        "bowtie",
        rustgis_data::GeometryType::Polygon,
        vec![Field::new("name", FieldType::Text)],
    );
    let bow = Geometry::Polygon(vec![vec![vec![
        Coord::new(0.0, 0.0),
        Coord::new(0.02, 0.02),
        Coord::new(0.02, 0.0),
        Coord::new(0.0, 0.02),
        Coord::new(0.0, 0.0),
    ]]]);
    ds.push(Some(bow), vec![Value::Text("BOW".into())]);
    ds
}
