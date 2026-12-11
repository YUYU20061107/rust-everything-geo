//! Geometry helpers over `rustgis_data::Geometry`: areas, validity, fingerprints.
//! Areas are computed by the kernel itself from the read-back output geometry
//! (never trusted from the operator), per design summary §4.1.

use rustgis_data::{Coord, Dataset, Geometry, Measure};
use sha2::{Digest, Sha256};

/// Shoelace area of one ring (signed), in native coordinate units squared.
pub fn ring_area_native(ring: &[Coord]) -> f64 {
    let mut a = 0.0;
    if ring.len() < 2 {
        return 0.0;
    }
    for i in 0..ring.len() {
        let p = ring[i];
        let q = ring[(i + 1) % ring.len()];
        a += p.x * q.y - q.x * p.y;
    }
    a / 2.0
}

/// Total polygon area of a geometry in native units squared (shells - holes).
pub fn geometry_area_native(g: &Geometry) -> f64 {
    match g {
        Geometry::Polygon(polys) => polys
            .iter()
            .map(|rings| {
                rings
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let a = ring_area_native(r).abs();
                        if i == 0 { a } else { -a }
                    })
                    .sum::<f64>()
            })
            .sum(),
        _ => 0.0,
    }
}

/// Total area in square metres: geodesic (WGS 84 ellipsoid, via rustgis-data's
/// `wgs84_measure`) for geographic datasets, plane shoelace scaled by the CRS
/// unit for projected ones.
pub fn dataset_area_m2(ds: &Dataset) -> Option<f64> {
    let crs = ds.coord_crs();
    if crs.is_geographic() {
        let mut total = 0.0;
        for row in ds.features.rows() {
            if let Some(g) = row.geometry() {
                match ds.wgs84_measure(g, Measure::Area) {
                    Ok(Some(a)) => total += a.abs(),
                    Ok(None) => {}
                    Err(_) => return None,
                }
            }
        }
        Some(total)
    } else {
        let unit = crs.metres_per_unit();
        let mut total = 0.0;
        for row in ds.features.rows() {
            if let Some(g) = row.geometry() {
                total += geometry_area_native(g).abs();
            }
        }
        Some(total * unit * unit)
    }
}

/// One geometry's area in m² under the dataset's CRS (geodesic for
/// geographic, plane × unit² otherwise).
pub fn geometry_area_m2(ds: &Dataset, g: &Geometry) -> Option<f64> {
    let crs = ds.coord_crs();
    if crs.is_geographic() {
        ds.wgs84_measure(g, Measure::Area).ok().flatten().map(|a| a.abs())
    } else {
        let u = crs.metres_per_unit();
        Some(geometry_area_native(g).abs() * u * u)
    }
}

/// Total area in native units squared (degrees^2 for lon/lat data).
pub fn dataset_area_native(ds: &Dataset) -> f64 {
    let mut total = 0.0;
    for row in ds.features.rows() {
        if let Some(g) = row.geometry() {
            total += geometry_area_native(g).abs();
        }
    }
    total
}

fn orient(a: Coord, b: Coord, c: Coord) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn on_segment(a: Coord, b: Coord, c: Coord) -> bool {
    // b on segment a-c (collinear case only)
    b.x >= a.x.min(c.x) - 1e-12 && b.x <= a.x.max(c.x) + 1e-12 && b.y >= a.y.min(c.y) - 1e-12 && b.y <= a.y.max(c.y) + 1e-12
}

/// Do segments p1p2 and p3p4 intersect (including touching)?
fn segments_intersect(p1: Coord, p2: Coord, p3: Coord, p4: Coord) -> bool {
    let d1 = orient(p3, p4, p1);
    let d2 = orient(p3, p4, p2);
    let d3 = orient(p1, p2, p3);
    let d4 = orient(p1, p2, p4);
    if ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0)) {
        return true;
    }
    (d1 == 0.0 && on_segment(p3, p1, p4))
        || (d2 == 0.0 && on_segment(p3, p2, p4))
        || (d3 == 0.0 && on_segment(p1, p3, p2))
        || (d4 == 0.0 && on_segment(p1, p4, p2))
}

fn point_in_ring(pt: Coord, ring: &[Coord]) -> bool {
    // Ray casting; ring treated as closed.
    let mut inside = false;
    let n = ring.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        if (a.y > pt.y) != (b.y > pt.y) {
            let x = a.x + (pt.y - a.y) * (b.x - a.x) / (b.y - a.y);
            if pt.x < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// Is a ring simple (non-self-intersecting)? Adjacent segments sharing an
/// endpoint are fine. O(n^2) with a size guard: rings above the guard are
/// reported as "unchecked" by returning true and letting the caller note it —
/// no, spec says never silent: the caller counts unchecked rings separately.
/// Here we return (simple, checked).
pub fn ring_simple(ring: &[Coord]) -> (bool, bool) {
    // Distinct vertices in order, dropping a duplicated closing point.
    let mut pts: Vec<Coord> = Vec::with_capacity(ring.len());
    for &c in ring {
        if pts.last().is_none_or(|l: &Coord| l.x != c.x || l.y != c.y) {
            pts.push(c);
        }
    }
    if pts.len() > 1 {
        let first = pts[0];
        let last = pts[pts.len() - 1];
        if first.x == last.x && first.y == last.y {
            pts.pop();
        }
    }
    let n = pts.len();
    if n < 3 {
        return (false, true);
    }
    if n > 4096 {
        return (true, false); // too large for the O(n^2) check
    }
    for i in 0..n {
        let a1 = pts[i];
        let a2 = pts[(i + 1) % n];
        if a1.x == a2.x && a1.y == a2.y {
            return (false, true); // zero-length edge
        }
        for j in (i + 1)..n {
            // Skip adjacent edges (they share a vertex by construction).
            if j == i + 1 || (i == 0 && j == n - 1) {
                continue;
            }
            let b1 = pts[j];
            let b2 = pts[(j + 1) % n];
            if segments_intersect(a1, a2, b1, b2) {
                return (false, true);
            }
        }
    }
    (true, true)
}

/// Validate one geometry. Returns a list of problems (empty = valid) and the
/// number of rings that could not be fully checked (size guard).
pub fn geometry_problems(g: &Geometry) -> (Vec<String>, usize) {
    let mut problems = Vec::new();
    let mut unchecked = 0usize;
    if !g.is_finite() {
        problems.push("non-finite coordinate".to_string());
        return (problems, unchecked);
    }
    match g {
        Geometry::Point(_) => {}
        Geometry::MultiPoint(v) => {
            if v.is_empty() {
                problems.push("empty multipoint".into());
            }
        }
        Geometry::Line(parts) => {
            for (i, part) in parts.iter().enumerate() {
                if part.len() < 2 {
                    problems.push(format!("line part {i} has fewer than 2 points"));
                }
            }
        }
        Geometry::Polygon(polys) => {
            if polys.is_empty() {
                problems.push("polygon with no shells".into());
            }
            for (pi, rings) in polys.iter().enumerate() {
                if rings.is_empty() {
                    problems.push(format!("polygon {pi} has no rings"));
                    continue;
                }
                for (ri, ring) in rings.iter().enumerate() {
                    let distinct: std::collections::HashSet<(u64, u64)> =
                        ring.iter().map(|c| (c.x.to_bits(), c.y.to_bits())).collect();
                    if distinct.len() < 3 {
                        problems.push(format!("polygon {pi} ring {ri} has fewer than 3 distinct points"));
                        continue;
                    }
                    let (simple, checked) = ring_simple(ring);
                    if !checked {
                        unchecked += 1;
                    }
                    if !simple {
                        problems.push(format!("polygon {pi} ring {ri} is self-intersecting or degenerate"));
                    }
                    if ri > 0 {
                        // Hole must lie inside its shell.
                        if let Some(&hp) = ring.first() {
                            if !point_in_ring(hp, &rings[0]) {
                                problems.push(format!("polygon {pi} hole {ri} starts outside its shell"));
                            }
                        }
                    }
                }
                // Shell area must be positive.
                if let Some(shell) = rings.first() {
                    if ring_area_native(shell).abs() == 0.0 {
                        problems.push(format!("polygon {pi} shell has zero area"));
                    }
                }
            }
        }
    }
    (problems, unchecked)
}

/// Content fingerprint of a dataset (design summary §4.4): sha256 over a canonical
/// summary of schema + geometry + attribute text.
pub fn fingerprint(ds: &Dataset) -> String {
    let mut h = Sha256::new();
    h.update(ds.name.as_bytes());
    h.update(format!("{:?}", ds.geometry_type).as_bytes());
    h.update(format!("epsg:{}", ds.coord_crs().epsg()).as_bytes());
    for f in &ds.fields {
        h.update(f.name.as_bytes());
        h.update(format!("{:?}", f.ty).as_bytes());
    }
    for row in ds.features.rows() {
        if let Some(g) = row.geometry() {
            h.update(rustgis_data::io::geometry_to_geojson(g).to_string().as_bytes());
        } else {
            h.update(b"null");
        }
        for v in row.values() {
            h.update(v.to_file_text().as_bytes());
            h.update(b"|");
        }
    }
    let digest = h.finalize();
    let mut out = String::with_capacity(71);
    out.push_str("sha256:");
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}
