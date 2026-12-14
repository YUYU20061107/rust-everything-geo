#![forbid(unsafe_code)]
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "geo-evidence OBSERVATIONS.csv PAIRS.csv > evidence.geojson
OBSERVATIONS: id,lat,lon,year|date[,heading] (WGS84, YYYY or YYYY-MM-DD).
PAIRS: geo-pair CSV output. All observations and cross-year candidates are emitted.
Each input <=32 MiB, <=200000 records. No imagery, network or external GIS required.";
const PAIR_COLUMNS: &str =
    "id_a,id_b,year_a,year_b,distance_m,heading_delta_deg,radius_m,max_heading_deg,missing_heading";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn split(line: &str) -> Result<Vec<String>> {
    if line.contains(['\r', '\0']) {
        return Err("invalid control character".into());
    }
    let mut chars = line.chars().peekable();
    let mut row = Vec::new();
    loop {
        if row.len() >= 9 {
            return Err("too many columns".into());
        }
        let mut s = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                match chars.next() {
                    Some('"') => {
                        if chars.next_if_eq(&'"').is_none() {
                            break;
                        } else {
                            s.push('"')
                        }
                    }
                    Some(c) => s.push(c),
                    None => return Err("unterminated quoted field".into()),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| *c != ',') {
                if c == '"' {
                    return Err("quote in unquoted field".into());
                }
                s.push(c);
            }
        }
        row.push(s.trim().to_owned());
        match chars.next() {
            None => return Ok(row),
            Some(',') => (),
            _ => return Err("invalid character after quote".into()),
        }
    }
}

fn table(
    path: &Path,
    pairs: bool,
    mut add: impl FnMut(&[String], bool) -> Result<()>,
) -> Result<()> {
    const LIMIT: u64 = 32 * 1024 * 1024;
    let mut input = String::new();
    std::fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut input)?;
    if input.len() as u64 > LIMIT {
        return Err("input larger than 32 MiB".into());
    }
    let mut lines = input.trim_start_matches('\u{feff}').lines();
    let header = split(lines.next().ok_or("missing header")?)?;
    let by_date = header.iter().any(|v| v == "date");
    let expected = if pairs {
        PAIR_COLUMNS.to_owned()
    } else {
        format!(
            "id,lat,lon,{}{}",
            if by_date { "date" } else { "year" },
            if header.iter().any(|v| v == "heading") {
                ",heading"
            } else {
                ""
            }
        )
    };
    let order = expected
        .split(',')
        .map(|name| {
            header
                .iter()
                .position(|x| x == name)
                .ok_or_else(|| format!("expected columns: {expected}"))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if order.len() != header.len() {
        return Err(format!("expected columns: {expected}").into());
    }
    for (i, line) in lines.enumerate() {
        let row = || -> Result<Vec<String>> {
            if i >= 200_000 {
                return Err("more than 200000 data rows".into());
            }
            let mut vals = split(line)?;
            if vals.len() != header.len() {
                return Err("wrong number of columns".into());
            }
            let vals: Vec<_> = order
                .iter()
                .map(|&j| std::mem::take(&mut vals[j]))
                .collect();
            Ok(vals)
        };
        row()
            .and_then(|fields| add(&fields, by_date))
            .map_err(|e| format!("line {}: {e}", i + 2))?;
    }
    Ok(())
}

fn year(s: &str, date: bool) -> Result<u16> {
    if s.len() != if date { 10 } else { 4 }
        || !s.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return Err("expected YYYY or YYYY-MM-DD as declared".into());
    }
    let y = s[..4].parse::<u16>()?;
    if y == 0 {
        return Err("year must be positive".into());
    }
    if date {
        let month = s[5..7].parse::<usize>()?;
        let day = s[8..].parse::<u8>()?;
        let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
        let days = [
            0,
            31,
            28 + u8::from(leap),
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        if month > 12 || day == 0 || day > days[month] {
            return Err("invalid calendar date".into());
        }
    }
    Ok(y)
}

fn number(s: &str, lo: f64, hi: f64, name: &str) -> Result<f64> {
    s.parse()
        .ok()
        .filter(|n| (lo..=hi).contains(n))
        .ok_or_else(|| format!("invalid {name}").into())
}
fn optional(s: &str, max: f64, name: &str) -> Result<Option<f64>> {
    if s.is_empty() {
        Ok(None)
    } else {
        Ok(Some(number(s, 0., max, name)?))
    }
}

struct View {
    lat: f64,
    lon: f64,
    year: u16,
    date: Option<String>,
    heading: Option<f64>,
}
impl View {
    fn parse(f: &[String], is_date: bool) -> Result<Self> {
        if f[0].is_empty() || f[0].len() > 1024 || f[0].chars().any(char::is_control) {
            return Err("invalid id".into());
        }
        let heading = if f.len() == 5 {
            optional(&f[4], 360., "heading")?
        } else {
            None
        };
        if heading == Some(360.) {
            return Err("heading must be less than 360".into());
        }
        Ok(Self {
            lat: number(&f[1], -90., 90., "latitude")?,
            lon: number(&f[2], -180., 180., "longitude")?,
            year: year(&f[3], is_date)?,
            date: is_date.then(|| f[3].clone()),
            heading,
        })
    }
    fn same_place(&self, b: &Self) -> bool {
        self.lat == b.lat
            && (self.lon == b.lon
                || (self.lon.abs() == 180. && b.lon.abs() == 180.)
                || self.lat.abs() == 90.)
    }
    fn coords(&self) -> String {
        format!("[{},{}]", self.lon, self.lat)
    }
    // Independent spherical inverse: atan2 of transverse and radial projections.
    fn distance(&self, b: &Self) -> f64 {
        let (s, c) = self.lat.to_radians().sin_cos();
        let (t, u) = b.lat.to_radians().sin_cos();
        let (sn, cs) = (b.lon - self.lon).to_radians().sin_cos();
        (u * sn).hypot(c * t - s * u * cs).atan2(s * t + c * u * cs) * 6_371_008.8
    }
}

struct Edge<'a> {
    a: &'a View,
    b: &'a View,
    meters: f64,
    delta: Option<f64>,
    radius: f64,
    limit: Option<f64>,
    allow: bool,
}
impl<'a> Edge<'a> {
    fn parse(f: &[String], views: &'a BTreeMap<String, View>) -> Result<Self> {
        let a = views.get(&f[0]).ok_or("unknown id_a")?;
        let b = views.get(&f[1]).ok_or("unknown id_b")?;
        if year(&f[2], false)? != a.year || year(&f[3], false)? != b.year || a.year >= b.year {
            return Err("years disagree or are not strictly increasing".into());
        }
        let radius = number(&f[6], 0., f64::MAX, "radius_m")?;
        let meters = number(&f[4], 0., radius, "distance_m or radius constraint")?;
        if (a.distance(b) - meters).abs() > 1e-6 || (radius == 0. && !a.same_place(b)) {
            return Err("distance disagrees with coordinates".into());
        }
        let delta = optional(&f[5], 180., "heading_delta_deg")?;
        let limit = optional(&f[7], 180., "max_heading_deg")?;
        let allow = match f[8].as_str() {
            "allow" => true,
            "reject" if limit.is_some() => false,
            _ => return Err("invalid missing_heading policy".into()),
        };
        match (a.heading, b.heading, delta) {
            (Some(h), Some(k), Some(d)) => {
                let raw = (h - k).abs();
                // Match geo-pair's decimal normalization before applying inclusive limits.
                let expected = (raw.min(360. - raw) * 1e12).round() / 1e12;
                if (expected - d).abs() > 1e-9 || limit.is_some_and(|m| d > m || expected > m) {
                    return Err("heading mismatch or exceeds limit".into());
                }
            }
            (None, _, None) | (_, None, None) if allow => (),
            _ => return Err("missing heading inconsistent with observations or policy".into()),
        }
        Ok(Self {
            a,
            b,
            meters,
            delta,
            radius,
            limit,
            allow,
        })
    }
    fn geometry(&self) -> (&'static str, &'static str) {
        if self.a.same_place(self.b) {
            ("MultiPoint", "coincident")
        } else if (self.a.lon - self.b.lon).abs() >= 180. {
            ("MultiPoint", "longitude_wrap")
        } else if self.a.lat.abs() == 90. || self.b.lat.abs() == 90. {
            ("MultiPoint", "pole")
        } else {
            ("LineString", "segment")
        }
    }
}

// IDs reject control characters; other strings are validated dates or fixed values.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}
fn nullable(n: Option<f64>) -> String {
    n.map_or_else(|| "null".to_owned(), |x| x.to_string())
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if args.len() != 2 {
        return Err(USAGE.into());
    }
    let mut views = BTreeMap::new();
    table(Path::new(&args[0]), false, |f, by_date| {
        let view = View::parse(f, by_date)?;
        if views.insert(f[0].clone(), view).is_some() {
            return Err("duplicate observation id".into());
        }
        Ok(())
    })
    .map_err(|e| format!("observations: {e}"))?;
    let mut edges = BTreeMap::new();
    table(Path::new(&args[1]), true, |f, _| {
        let edge = Edge::parse(f, &views)?;
        if edges.insert((f[0].clone(), f[1].clone()), edge).is_some() {
            return Err("duplicate pair".into());
        }
        Ok(())
    })
    .map_err(|e| format!("pairs: {e}"))?;

    let mut out = io::BufWriter::new(io::stdout().lock());
    writeln!(out, r#"{{"type":"FeatureCollection","features":["#)?;
    let mut sep = "";
    for (id, v) in &views {
        writeln!(
            out,
            r#"{sep}{{"type":"Feature","geometry":{{"type":"Point","coordinates":{}}},"properties":{{"kind":"observation","id":{},"year":{},"date":{},"heading":{}}}}}"#,
            v.coords(),
            quote(id),
            v.year,
            v.date.as_deref().map_or_else(|| "null".to_owned(), quote),
            nullable(v.heading)
        )?;
        sep = ",";
    }
    for ((ida, idb), e) in &edges {
        let (geom, mode) = e.geometry();
        writeln!(
            out,
            r#"{sep}{{"type":"Feature","geometry":{{"type":"{geom}","coordinates":[{},{}]}},"properties":{{"kind":"pair","display":"{mode}","id_a":{},"id_b":{},"year_a":{},"year_b":{},"distance_m":{},"heading_delta_deg":{},"radius_m":{},"max_heading_deg":{},"missing_heading":"{}"}}}}"#,
            e.a.coords(),
            e.b.coords(),
            quote(ida),
            quote(idb),
            e.a.year,
            e.b.year,
            e.meters,
            nullable(e.delta),
            e.radius,
            nullable(e.limit),
            if e.allow { "allow" } else { "reject" }
        )?;
    }
    writeln!(out, "]}}")?;
    Ok(out.flush()?)
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("geo-evidence: {e}");
            ExitCode::from(2)
        }
    }
}
