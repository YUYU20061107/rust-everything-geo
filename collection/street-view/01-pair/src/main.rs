#![forbid(unsafe_code)]
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Write};
use std::process::ExitCode;

const USAGE: &str =
    "geo-pair INPUT.csv --radius METRES [--max-heading DEGREES [--missing-heading reject|allow]]
CSV: id,lat,lon,year[,heading] or id,lat,lon,date[,heading] (YYYY-MM-DD).
WGS84 lon/lat degrees; mean sphere R=6371008.8 m, inclusive bounds, different years only.
Missing heading: allowed without a heading filter; rejected by default with one.
Writes CSV to stdout; no image matching, downloading or reprojection.";
const EARTH: f64 = 6_371_008.8;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
struct Options {
    radius: f64,
    limit: Option<f64>,
    missing: String,
}
fn numeric(s: &str, field: &str) -> Result<f64> {
    s.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("{field}: expected a finite number").into())
}
fn options(mut args: impl Iterator<Item = String>) -> Result<Options> {
    let (mut radius, mut limit, mut missing) = (None, None, None);
    while let Some(flag) = args.next() {
        let v = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--radius" if radius.is_none() => radius = Some(numeric(&v, "radius")?),
            "--max-heading" if limit.is_none() => limit = Some(numeric(&v, "max heading")?),
            "--missing-heading"
                if missing.is_none() && matches!(v.as_str(), "reject" | "allow") =>
            {
                missing = Some(v)
            }
            _ => return Err(format!("unknown, repeated or invalid option: {flag} {v}").into()),
        }
    }
    let radius = radius.ok_or("--radius is required")?;
    if radius < 0.0 {
        return Err("radius must be >= 0 metres".into());
    }
    if let Some(d) = limit {
        if !(0.0..=180.0).contains(&d) {
            return Err("max heading must be in [0,180]".into());
        }
    } else if missing.is_some() {
        return Err("--missing-heading requires --max-heading".into());
    }
    Ok(Options {
        radius,
        limit,
        missing: missing.unwrap_or_else(|| if limit.is_some() { "reject" } else { "allow" }.into()),
    })
}

// Strict one-line CSV. Doubled quotes are the only escapes within quoted fields.
fn fields(s: &str) -> Result<Vec<String>> {
    if s.contains(['\r', '\n', '\0']) {
        return Err("invalid control character".into());
    }
    let mut chars = s.chars().peekable();
    let mut out = Vec::new();
    loop {
        let mut field = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                match chars.next() {
                    Some('"') if chars.next_if_eq(&'"').is_none() => break,
                    Some(c) => field.push(c),
                    None => {
                        return Err("unclosed double quote (multiline CSV not supported)".into())
                    }
                }
            }
        } else {
            while let Some(c) = chars.next_if(|&c| c != ',') {
                if c == '"' {
                    return Err("unexpected quote in unquoted field".into());
                }
                field.push(c);
            }
        }
        out.push(field);
        match chars.next() {
            None => return Ok(out),
            Some(',') if out.len() < 5 => {}
            Some(',') => return Err("too many fields".into()),
            _ => return Err("unexpected character after closing quote".into()),
        }
    }
}
fn quote(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

fn year(s: &str, date: bool) -> Result<u16> {
    let bytes = s.as_bytes();
    if bytes.len() != if date { 10 } else { 4 }
        || !s.is_ascii()
        || !bytes[..4].iter().all(u8::is_ascii_digit)
    {
        return Err("expected YYYY or YYYY-MM-DD as declared".into());
    }
    let y = s[..4].parse::<u16>()?;
    if y == 0 {
        return Err("year 0000 is invalid".into());
    }
    if date {
        if bytes[4] != b'-'
            || bytes[7] != b'-'
            || !bytes[5..7]
                .iter()
                .chain(&bytes[8..])
                .all(u8::is_ascii_digit)
        {
            return Err("expected YYYY-MM-DD".into());
        }
        let m = s[5..7].parse::<usize>()?;
        let d = s[8..].parse::<u8>()?;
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
        if m > 12 || d == 0 || d > days[m] {
            return Err("invalid calendar date".into());
        }
    }
    Ok(y)
}
#[derive(Debug)]
struct View {
    id: String,
    year: u16,
    xyz: [f64; 3],
    heading: Option<f64>,
}
fn unit(lat: f64, lon: f64) -> [f64; 3] {
    // Canonicalize identical locations before the radius=0 comparison.
    if lat.abs() == 90.0 {
        return [0., 0., lat.signum()];
    }
    let (s, c) = lat.to_radians().sin_cos();
    let (sl, cl) = if lon.abs() == 180.0 {
        (0., -1.)
    } else {
        lon.to_radians().sin_cos()
    };
    [c * cl, c * sl, s]
}
fn read_views(input: impl BufRead) -> Result<Vec<View>> {
    let mut lines = input.lines();
    let first = lines.next().ok_or("missing CSV header")??;
    let names = fields(first.trim_start_matches('\u{feff}'))?;
    let mut idx = HashMap::new();
    for (i, k) in names.iter().enumerate() {
        let k = k.trim();
        if !matches!(k, "id" | "lat" | "lon" | "heading" | "year" | "date")
            || idx.insert(k, i).is_some()
        {
            return Err(format!("unexpected or repeated column {k}").into());
        }
    }
    if !["id", "lat", "lon"].iter().all(|k| idx.contains_key(k))
        || idx.contains_key("year") == idx.contains_key("date")
    {
        return Err("require id,lat,lon and exactly one of year or date; heading optional".into());
    }
    let date = idx.contains_key("date");
    let mut ids = HashSet::new();
    let mut rows = Vec::new();
    let mut parse = |line: &str| -> Result<View> {
        let f = fields(line)?;
        if f.len() != names.len() {
            return Err("field count disagrees with header".into());
        }
        let val = |k: &str| f[idx[k]].trim();
        let id = val("id");
        if id.is_empty() || id.chars().any(char::is_control) {
            return Err("invalid or empty id".into());
        }
        if !ids.insert(id.to_owned()) {
            return Err(format!("duplicate id: {id}").into());
        }
        let lat = numeric(val("lat"), "lat")?;
        let lon = numeric(val("lon"), "lon")?;
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return Err("coordinates outside WGS84 latitude/longitude ranges".into());
        }
        let h = idx.get("heading").map(|&i| f[i].trim()).unwrap_or("");
        let heading = if h.is_empty() {
            None
        } else {
            let deg = numeric(h, "heading")?;
            if !(0.0..360.0).contains(&deg) {
                return Err("heading must be in [0,360)".into());
            }
            Some(deg)
        };
        Ok(View {
            id: id.to_owned(),
            year: year(val(if date { "date" } else { "year" }), date)?,
            xyz: unit(lat, lon),
            heading,
        })
    };
    for (i, line) in lines.enumerate() {
        rows.push(parse(&line?).map_err(|e| format!("line {}: {e}", i + 2))?);
    }
    rows.sort_unstable_by(|a, b| (a.year, &a.id).cmp(&(b.year, &b.id)));
    // Sort by decoded IDs, not CSV escape characters.
    for v in &mut rows {
        if v.id.contains([',', '"']) {
            v.id = quote(&v.id)
        }
    }
    Ok(rows)
}

// Half-angle formula is stable for both nearby and nearly antipodal points.
fn distance([x, y, z]: [f64; 3], [u, v, w]: [f64; 3]) -> f64 {
    let diff = (x - u).hypot(y - v).hypot(z - w);
    let sum = (x + u).hypot(y + v).hypot(z + w);
    2.0 * EARTH * diff.atan2(sum)
}
fn write_pairs(rows: &[View], opt: &Options, mut out: impl Write) -> Result<()> {
    // |unit_a - unit_b| <= arc distance / R. Padding keeps qualifying
    // components < one cell apart even at tiny radii and grid boundaries.
    let width = opt.radius / EARTH + 1e-10;
    let cell = |v: &View| v.xyz.map(|x| (x / width).floor() as i64);
    let mut grid = HashMap::<[i64; 3], Vec<usize>>::new();
    for (i, v) in rows.iter().enumerate() {
        grid.entry(cell(v)).or_default().push(i);
    }
    let limit = opt.limit.map(|v| v.to_string()).unwrap_or_default();
    writeln!(out,"id_a,id_b,year_a,year_b,distance_m,heading_delta_deg,radius_m,max_heading_deg,missing_heading")?;
    let mut hits = Vec::new();
    for (i, a) in rows.iter().enumerate() {
        let [x, y, z] = cell(a);
        hits.clear();
        for cx in x - 1..=x + 1 {
            for cy in y - 1..=y + 1 {
                for cz in z - 1..=z + 1 {
                    let Some(indices) = grid.get(&[cx, cy, cz]) else {
                        continue;
                    };
                    // Bucket entries are in chronological order. Skip all earlier and same-year records.
                    let start = indices.partition_point(|&j| rows[j].year <= a.year);
                    for &j in &indices[start..] {
                        debug_assert!(j > i);
                        let b = &rows[j];
                        let delta = a.heading.zip(b.heading).map(|(h, k)| {
                            let diff = (h - k).abs();
                            // Suppress subtraction noise at decimal thresholds (e.g. 359.9 vs 0.1).
                            (diff.min(360.0 - diff) * 1e12).round() / 1e12
                        });
                        if let Some(max) = opt.limit {
                            if delta.map_or(opt.missing == "reject", |d| d > max) {
                                continue;
                            }
                        }
                        let d = distance(a.xyz, b.xyz);
                        if d <= opt.radius {
                            hits.push((j, d, delta))
                        }
                    }
                }
            }
        }
        hits.sort_unstable_by_key(|&(j, _, _)| j);
        for &(j, d, delta) in &hits {
            let b = &rows[j];
            let angle = delta.map(|v| v.to_string()).unwrap_or_default();
            writeln!(
                out,
                "{},{},{:04},{:04},{d},{angle},{},{limit},{}",
                a.id, b.id, a.year, b.year, opt.radius, opt.missing
            )?;
        }
    }
    out.flush()?;
    Ok(())
}
fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or(USAGE)?;
    if path == "--help" || path == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let opt = options(args.map(|s| s.to_string_lossy().into_owned()))?;
    let file = std::fs::File::open(path)?;
    let rows = read_views(io::BufReader::new(file))?;
    write_pairs(&rows, &opt, io::BufWriter::new(io::stdout().lock()))
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("geo-pair: {e}");
            ExitCode::from(2)
        }
    }
}
