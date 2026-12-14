//! Exact spherical predicate with a conservative 3-D prefilter.
//! The same-group count is independent of spatial proximity.
use crate::{input::Data, Point};
use std::collections::BTreeMap;
pub const EARTH_M: f64 = 6_371_008.8;
type Cell = [i32; 3];
type Buckets<'a> = BTreeMap<Cell, BTreeMap<&'a str, Vec<usize>>>;

pub struct ResultSet {
    pub cross: u128,
    pub near: u128,
    pub grouped: u128,
    pub both: u128,
    pub examples: Vec<(usize, usize)>,
}
impl ResultSet {
    pub fn flagged(&self) -> u128 {
        self.near + self.grouped - self.both
    }
}

impl Point {
    pub fn new(id: String, split: String, lat: f64, lon: f64, group: Option<String>) -> Self {
        let (z, c) = lat.to_radians().sin_cos();
        let (s, l) = lon.to_radians().sin_cos();
        let sincos = if lat.abs() == 90. { 0. } else { c };
        Self {
            id,
            split,
            lat,
            lon,
            group,
            xyz: [sincos * l, sincos * s, z],
            cos_lat: sincos,
        }
    }
    fn cell(&self, width: f64) -> Cell {
        self.xyz.map(|value| (value / width).floor() as i32)
    }
    pub fn distance(&self, other: &Self) -> f64 {
        let mut dlon = (self.lon - other.lon).abs();
        if dlon > 180. {
            // More accurate than subtracting a rounded near-360 degree value.
            dlon = (180. - self.lon.abs()) + (180. - other.lon.abs());
        }
        let hav = |deg: f64| (deg.to_radians() * 0.5).sin().powi(2);
        let c = self.cos_lat * other.cos_lat;
        // Use the antipode's haversine as well, avoiding 1-a cancellation.
        let a = hav(self.lat - other.lat) + c * hav(dlon);
        let b = hav(self.lat + other.lat) + c * hav(180. - dlon);
        2. * EARTH_M * a.sqrt().atan2(b.sqrt())
    }
    pub fn matches_group(&self, other: &Self) -> bool {
        self.group.is_some() && self.group == other.group
    }
}

#[derive(Default)]
struct Group<'a> {
    members: Vec<usize>,
    counts: BTreeMap<&'a str, usize>,
}
impl<'a> Group<'a> {
    fn push(&mut self, index: usize, split: &'a str) -> u128 {
        let count = self.counts.entry(split).or_default();
        let new = self.members.len() - *count;
        *count += 1;
        self.members.push(index);
        new as u128
    }
}

pub fn audit(data: &Data, radius: f64, limit: usize) -> ResultSet {
    let rows = &data.rows;
    let mut out = ResultSet {
        cross: 0,
        near: 0,
        grouped: 0,
        both: 0,
        examples: vec![],
    };
    let mut prior = 0u128;
    for &size in data.splits.values() {
        out.cross += prior * size as u128;
        prior += size as u128;
    }
    // Unit-sphere chord length <= angle in radians. A factor of two and
    // minimum width (~0.64 m) leave margin for rounding even at zero radius.
    let width = (2. * radius / EARTH_M).max(1e-7);
    let mut buckets = Buckets::new();
    let mut groups: BTreeMap<&str, Group> = BTreeMap::new();
    for (i, p) in rows.iter().enumerate() {
        buckets
            .entry(p.cell(width))
            .or_default()
            .entry(&p.split)
            .or_default()
            .push(i);
        if let Some(g) = p.group.as_deref() {
            out.grouped += groups.entry(g).or_default().push(i, &p.split);
        }
    }
    // Skip long runs of identical splits when sampling far-away group pairs.
    let mut after_run = vec![0usize; rows.len()];
    for g in groups.values() {
        let mut end = g.members.len();
        for (pos, &i) in g.members.iter().enumerate().rev() {
            if pos + 1 < g.members.len() && rows[i].split != rows[g.members[pos + 1]].split {
                end = pos + 1;
            }
            after_run[i] = end;
        }
    }
    let mut candidates = vec![];
    for (i, p) in rows.iter().enumerate() {
        let remaining = limit - out.examples.len();
        candidates.clear();
        let [x, y, z] = p.cell(width);
        // Every pair is visited at most once, even at +/-180° or a pole.
        for a in x - 1..=x + 1 {
            for b in y - 1..=y + 1 {
                for c in z - 1..=z + 1 {
                    let Some(by_split) = buckets.get(&[a, b, c]) else {
                        continue;
                    };
                    for (&label, indices) in by_split {
                        if label == p.split {
                            continue;
                        }
                        let start = indices.partition_point(|&j| j <= i);
                        for &j in &indices[start..] {
                            let q = &rows[j];
                            if p.distance(q) <= radius {
                                out.near += 1;
                                out.both += u128::from(p.matches_group(q));
                                if remaining > 0 {
                                    candidates.push(j);
                                }
                            }
                        }
                    }
                }
            }
        }
        if remaining > 0 {
            if let Some(name) = p.group.as_deref() {
                let g = &groups[name];
                candidates.extend(
                    g.members[after_run[i]..]
                        .iter()
                        .copied()
                        .filter(|&j| rows[j].split != p.split)
                        .take(remaining),
                );
            }
            candidates.sort_unstable();
            candidates.dedup();
            out.examples
                .extend(candidates.iter().take(remaining).map(|&j| (i, j)));
        }
    }
    out
}
