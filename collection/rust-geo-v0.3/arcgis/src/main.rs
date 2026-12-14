//! Fixed, serializable planar point workflow. No proprietary GIS runtime.
mod crs;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

type Res<T> = Result<T, String>;
const HELP: &str = "geo-flow PLAN.flow [stats|join|buffers|check]\n\
  Plan v2: explicit buffer.crs and join.crs in the same projected metre EPSG.\n\
  stats (default) prints aggregates, join prints matched pairs, buffers prints\n\
  exact circle parameters. check validates both layers and CRS. Output goes to stdout.\n\
  Example: geo-flow examples/survey.flow stats";

struct Plan {
    grid: crs::Grid,
    centers: PathBuf,
    samples: PathBuf,
    radius: f64,
    field: String,
}

fn number(raw: &str, field: &str) -> Res<f64> {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("expected a finite number in {field}"))
}

fn plan(path: &Path) -> Res<Plan> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut kv = BTreeMap::new();
    for (n, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("line {}: expected key=value", n + 1))?;
        let (key, value) = (key.trim(), value.trim());
        if !matches!(
            key,
            "version"
                | "units"
                | "buffer.crs"
                | "join.crs"
                | "buffer.input"
                | "buffer.radius"
                | "join.input"
                | "stats.field"
        ) {
            return Err(format!("line {}: unknown key {key}", n + 1));
        }
        if value.is_empty() || kv.insert(key, value).is_some() {
            return Err(format!("line {}: empty or duplicate {key}", n + 1));
        }
    }
    let get = |k: &str| kv.get(k).copied().ok_or_else(|| format!("missing {k}"));
    if get("version")? != "2" {
        return Err("require version=2: verify source coordinates, then set buffer.crs and join.crs explicitly (e.g. EPSG:32649 for WGS 84 / UTM zone 49N); never relabel degrees as metres".into());
    }
    if get("units")? != "m" {
        return Err("expected units=m".into());
    }
    let grid = crs::Grid::new(get("buffer.crs")?, get("join.crs")?)?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let radius = number(get("buffer.radius")?, "buffer.radius")?;
    if radius <= 0.0 {
        return Err("buffer.radius must be positive".into());
    }
    let field = get("stats.field")?;
    if matches!(field, "id" | "x" | "y") {
        return Err("stats.field must be a measurement, not id/x/y".into());
    }
    Ok(Plan {
        grid,
        centers: base.join(get("buffer.input")?),
        samples: base.join(get("join.input")?),
        radius,
        field: field.into(),
    })
}

// One physical line per record. Doubled quotes and commas inside quotes are supported.
fn csv(line: &str) -> Res<Vec<String>> {
    let mut it = line.chars().peekable();
    let mut cells = Vec::new();
    if line.contains(['\r', '\0']) {
        return Err("unexpected CR or NUL".into());
    }
    loop {
        let mut s = String::new();
        if it.peek() == Some(&'"') {
            it.next();
            loop {
                match it.next() {
                    Some('"') if it.peek() == Some(&'"') => {
                        it.next();
                        s.push('"');
                    }
                    Some('"') => break,
                    Some(c) => s.push(c),
                    None => return Err("unclosed CSV quote; multiline fields unsupported".into()),
                }
            }
        } else {
            while let Some(&c) = it.peek() {
                if c == ',' {
                    break;
                }
                if c == '"' {
                    return Err("unexpected quote in unquoted field".into());
                }
                s.push(c);
                it.next();
            }
        }
        cells.push(s);
        match it.next() {
            Some(',') => {}
            None => break,
            _ => return Err("trailing text after CSV quote".into()),
        }
    }
    Ok(cells)
}

fn escape(s: &str) -> String {
    if s.contains([',', '"']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

struct Point {
    id: String,
    x: f64,
    y: f64,
    value: f64,
}
fn read_layer(path: &Path, field: Option<&str>) -> Res<Vec<Point>> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let header = csv(lines.next().ok_or("missing header")?)?;
    if header.iter().any(|s| s.trim().is_empty())
        || header.iter().collect::<BTreeSet<_>>().len() != header.len()
    {
        return Err("empty or duplicate header".into());
    }
    let index = |key: &str| {
        header
            .iter()
            .position(|s| s == key)
            .ok_or_else(|| format!("missing column {key}"))
    };
    let (id, x, y) = (index("id")?, index("x")?, index("y")?);
    let measurement = field.map(index).transpose()?;
    let mut points = Vec::new();
    let mut ids = BTreeSet::new();
    for (n, line) in lines.enumerate() {
        let mut parse = || -> Res<Point> {
            let cells = csv(line)?;
            if cells.len() != header.len() {
                return Err("wrong number of columns".into());
            }
            let key = &cells[id];
            if key.trim().is_empty() || !ids.insert(key.clone()) {
                return Err("empty or duplicate id".into());
            }
            let value = match measurement {
                Some(i) => number(&cells[i], &header[i])?,
                None => 0.0,
            };
            Ok(Point {
                id: key.clone(),
                x: number(&cells[x], "x")?,
                y: number(&cells[y], "y")?,
                value,
            })
        };
        points.push(parse().map_err(|e| format!("line {}: {e}", n + 2))?);
    }
    Ok(points)
}

struct Circle<'a> {
    center: &'a Point,
    r: f64,
}
impl Circle<'_> {
    // Points sorted by x. Use coordinate differences to avoid rounded x +/- r bounds.
    fn matches<'a>(&self, points: &'a [Point]) -> impl Iterator<Item = (&'a Point, f64)> {
        let (x, y, r) = (self.center.x, self.center.y, self.r);
        let start = points.partition_point(|p| p.x - x < -r);
        let end = points.partition_point(|p| p.x - x <= r);
        points[start..end].iter().filter_map(move |p| {
            let distance = (p.x - x).hypot(p.y - y);
            (distance <= r).then_some((p, distance))
        })
    }
}

#[derive(Default)]
struct Stats {
    n: usize,
    sum: f64,
    correction: f64,
    min: f64,
    max: f64,
}
impl Stats {
    fn add(&mut self, v: f64) -> Res<()> {
        if self.n == 0 {
            self.min = v;
            self.max = v
        }
        self.n += 1;
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        // Neumaier compensated summation.
        let s = self.sum + v;
        self.correction += if self.sum.abs() >= v.abs() {
            (self.sum - s) + v
        } else {
            (v - s) + self.sum
        };
        self.sum = s;
        if !(self.sum + self.correction).is_finite() {
            return Err("sum overflow".into());
        }
        Ok(())
    }
    fn row(&self, id: &str) -> String {
        if self.n == 0 {
            return format!("{id},0,0,,,");
        }
        let sum = self.sum + self.correction;
        format!(
            "{id},{},{sum},{},{},{}",
            self.n,
            sum / self.n as f64,
            self.min,
            self.max
        )
    }
}

fn run() -> Res<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{HELP}");
        return Ok(());
    }
    if args.is_empty() || args.len() > 2 {
        return Err(HELP.into());
    }
    let mode = args
        .get(1)
        .map_or(Some("stats"), |s| s.to_str())
        .ok_or("invalid mode")?;
    if !matches!(mode, "stats" | "buffers" | "join" | "check") {
        return Err(format!("unknown mode: {mode}\n{HELP}"));
    }
    let p = plan(Path::new(&args[0])).map_err(|e| format!("[plan] {e}"))?;
    let mut centers = read_layer(&p.centers, None)
        .map_err(|e| format!("[buffer] {}: {e}", p.centers.display()))?;
    p.grid
        .check(&centers)
        .map_err(|e| format!("[buffer] {e}"))?;
    centers.sort_by(|a, b| a.id.cmp(&b.id));
    let mut samples = read_layer(&p.samples, Some(&p.field))
        .map_err(|e| format!("[join] {}: {e}", p.samples.display()))?;
    p.grid.check(&samples).map_err(|e| format!("[join] {e}"))?;
    samples.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.id.cmp(&b.id)));
    // Finish all fallible statistics before publishing any CSV bytes.  Store
    // one result per center, not all center/observation pairs.
    let mut summaries = Vec::new();
    if mode == "stats" {
        for center in &centers {
            let mut stats = Stats::default();
            for (obs, _) in (Circle {
                center,
                r: p.radius,
            })
            .matches(&samples)
            {
                stats
                    .add(obs.value)
                    .map_err(|e| format!("[stats] center {}: {e}", center.id))?;
            }
            summaries.push(stats);
        }
    }
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut emit = |line: &str| writeln!(out, "{line}").map_err(|e| format!("[output] {e}"));
    match mode {
        "check" => emit(&format!(
            "OK centers={} observations={} radius_m={} crs=EPSG:{} distance=planar",
            centers.len(),
            samples.len(),
            p.radius,
            p.grid.epsg
        ))?,
        "buffers" => emit("center_id,x,y,radius_m")?,
        "join" => emit("center_id,observation_id,distance_m,value")?,
        _ => emit("center_id,count,sum,mean,min,max")?,
    }
    if mode == "stats" {
        for (center, stats) in centers.iter().zip(summaries) {
            emit(&stats.row(&escape(&center.id)))?;
        }
    } else if mode != "check" {
        for center in &centers {
            let id = escape(&center.id);
            if mode == "buffers" {
                emit(&format!("{id},{},{},{}", center.x, center.y, p.radius))?;
            } else {
                for (obs, d) in (Circle {
                    center,
                    r: p.radius,
                })
                .matches(&samples)
                {
                    emit(&format!("{id},{},{d},{}", escape(&obs.id), obs.value))?;
                }
            }
        }
    }
    out.flush().map_err(|e| format!("[output] {e}"))
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("geo-flow: {e}");
            ExitCode::from(2)
        }
    }
}
