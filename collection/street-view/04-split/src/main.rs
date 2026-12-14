//! Offline audit for geographic leakage between labelled dataset splits.
mod audit;
mod input;
use std::{
    env,
    fmt::Write as _,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};
type Res<T> = Result<T, String>;
const HELP: &str = "geo-split-audit TABLE.csv --radius-m METRES [--max-findings N]\n\
  CSV: id,split,lat,lon with optional group/group_id/route/route_id.\n\
  Latitude and longitude are degrees. Inclusive spherical radius, no altitude.\n\
  JSON stdout; counts are exhaustive even when examples are capped (default 1000).\n\
  Exit 0: no detected leakage; 1: flagged pairs; 2: invalid input or I/O error.";
struct Point {
    id: String,
    split: String,
    lat: f64,
    lon: f64,
    group: Option<String>,
    xyz: [f64; 3],
    cos_lat: f64,
}
fn quoted(s: &str) -> String {
    // Input parser rejects C0 controls except TAB.
    format!(
        r#""{}""#,
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\t', "\\t")
    )
}
fn run() -> Res<u8> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() == 1 && matches!(args[0].as_str(), "--help" | "-h") {
        writeln!(io::stdout().lock(), "{HELP}").map_err(|e| e.to_string())?;
        return Ok(0);
    }
    if args.len() < 3 || args.len() % 2 == 0 {
        return Err(HELP.into());
    }
    let mut radius = None;
    let mut cap = None;
    for v in args[1..].chunks_exact(2) {
        match v[0].as_str() {
            "--radius-m" if radius.is_none() => {
                radius = Some(v[1].parse::<f64>().map_err(|_| "invalid radius")?)
            }
            "--max-findings" if cap.is_none() => {
                cap = Some(
                    v[1].parse::<usize>()
                        .map_err(|_| "invalid maximum findings")?,
                )
            }
            _ => return Err(format!("unknown or repeated option: {}", v[0])),
        }
    }
    let radius = radius.ok_or("--radius-m required")?;
    if !radius.is_finite() || !(0.0..=std::f64::consts::PI * audit::EARTH_M).contains(&radius) {
        return Err(
            "radius must be finite and between zero and half the Earth's circumference".into(),
        );
    }
    let limit = cap.unwrap_or(1000);
    let input = input::parse(Path::new(&args[0]))?;
    let result = audit::audit(&input, radius, limit);
    let flagged = result.flagged();
    let status = if flagged > 0 { "leakage" } else { "clean" };
    let group_column = input
        .group_column
        .as_deref()
        .map(quoted)
        .unwrap_or_else(|| "null".into());
    let group_check = if input.group_column.is_none() {
        "absent"
    } else if input.missing_group_rows == input.rows.len() {
        "empty"
    } else if input.missing_group_rows > 0 {
        "partial"
    } else {
        "complete"
    };
    let mut splits = String::new();
    for (k, size) in &input.splits {
        if !splits.is_empty() {
            splits.push(',');
        }
        write!(&mut splits, "{}:{size}", quoted(k)).unwrap();
    }
    let mut buf = io::BufWriter::new(io::stdout().lock());
    let write_json = || -> io::Result<()> {
        write!(
            buf,
            r#"{{"schema_version":1,"status":"{status}","radius_m":{radius},"earth_radius_m":{},"rows":{},"splits":{{{splits}}},"group_column":{group_column},"group_check":"{group_check}","missing_group_rows":{},"cross_split_pairs":{},"near_pairs":{},"same_group_pairs":{},"both_pairs":{},"flagged_pairs":{flagged},"findings_returned":{},"findings_truncated":{},"findings":["#,
            audit::EARTH_M,
            input.rows.len(),
            input.missing_group_rows,
            result.cross,
            result.near,
            result.grouped,
            result.both,
            result.examples.len(),
            flagged > result.examples.len() as u128
        )?;
        for (k, &(i, j)) in result.examples.iter().enumerate() {
            let a = &input.rows[i];
            let b = &input.rows[j];
            let distance = a.distance(b);
            if k > 0 {
                write!(buf, ",")?;
            }
            write!(
                buf,
                r#"{{"id_a":{},"split_a":{},"id_b":{},"split_b":{},"distance_m":{distance},"near":{},"same_group":{}}}"#,
                quoted(&a.id),
                quoted(&a.split),
                quoted(&b.id),
                quoted(&b.split),
                distance <= radius,
                a.matches_group(b)
            )?;
        }
        writeln!(buf, "]}}")?;
        buf.flush()
    };
    let mut output = write_json;
    output().map_err(|e| e.to_string())?;
    Ok(u8::from(flagged > 0))
}
fn main() -> ExitCode {
    match run() {
        Ok(n) => ExitCode::from(n),
        Err(e) => {
            eprintln!("geo-split-audit: {e}");
            ExitCode::from(2)
        }
    }
}
