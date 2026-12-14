//! Location residual quality gate. No fitting, no projection, no control leakage.
mod data;
mod report;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

type Res<T> = Result<T, String>;
const HELP:&str = "geo-loc-qc INPUT.csv --frame LOCAL_SITE_A --units m --max-h-p95 5 --max-v-p95 3 --min-check 3
CSV: id,role,ref_x,ref_y,ref_z,est_x,est_y,est_z   role: control or check.
Both sets must already use the named local Cartesian metre frame with common vertical datum.
Only check rows count; residual = estimate - reference. No fit or transform.
p95: nearest rank ceil(0.95*n), using horizontal XY distance and absolute Z error.
All options required. JSON to stdout; exit 0 pass/help, 1 valid QC failure, 2 invalid input or I/O.";

struct Config {
    path: PathBuf,
    frame: String,
    max_h: f64,
    max_v: f64,
    min_check: usize,
}
fn number(value: &str, field: &str) -> Res<f64> {
    let n = value
        .parse::<f64>()
        .map_err(|_| format!("invalid number in {field}"))?;
    if !n.is_finite() {
        return Err(format!("nonfinite number in {field}"));
    }
    // A tiny nonzero number silently rounded to zero could turn a failed gate into a pass.
    if n == 0.
        && value
            .split(['e', 'E'])
            .next()
            .unwrap_or("")
            .bytes()
            .any(|b| matches!(b, b'1'..=b'9'))
    {
        return Err(format!("number underflows in {field}"));
    }
    Ok(n)
}

fn parse(args: &[OsString]) -> Res<Config> {
    if args.is_empty() || args.len() % 2 == 0 {
        return Err(HELP.into());
    }
    let mut options = BTreeMap::new();
    for pair in args[1..].chunks_exact(2) {
        let key = pair[0].to_str().ok_or("non-UTF-8 option")?;
        let val = pair[1].to_str().ok_or("non-UTF-8 option value")?;
        if !matches!(
            key,
            "--frame" | "--units" | "--max-h-p95" | "--max-v-p95" | "--min-check"
        ) || options.insert(key, val).is_some()
        {
            return Err(format!("unknown or repeated option: {key}"));
        }
    }
    let get = |key: &str| {
        options
            .get(key)
            .copied()
            .ok_or_else(|| format!("required option: {key}"))
    };
    let frame = get("--frame")?;
    if frame.len() > 64
        || !frame.starts_with("LOCAL_")
        || frame.len() <= 6
        || !frame
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err("declare a local Cartesian frame name: LOCAL_<ASCII identifier> (1-58 letters, digits, hyphens or underscores after prefix)".into());
    }
    if get("--units")? != "m" {
        return Err("only --units m is supported; transform coordinates before QC".into());
    }
    let max_h = number(get("--max-h-p95")?, "--max-h-p95")?;
    let max_v = number(get("--max-v-p95")?, "--max-v-p95")?;
    if max_h < 0. || max_v < 0. {
        return Err("p95 thresholds must be nonnegative".into());
    }
    let min_check = get("--min-check")?
        .parse::<usize>()
        .map_err(|_| "invalid --min-check")?;
    if min_check == 0 {
        return Err("--min-check must be positive".into());
    }
    Ok(Config {
        path: PathBuf::from(&args[0]),
        frame: frame.to_owned(),
        max_h,
        max_v,
        min_check,
    })
}

fn run() -> Res<u8> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (text, code) = if args.len() == 1 && (args[0] == "-h" || args[0] == "--help") {
        (HELP.to_owned(), 0)
    } else {
        let p = parse(&args)?;
        let rows = data::read(&p.path)?;
        report::generate(&p, &rows)?
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    writeln!(out, "{text}")
        .and_then(|_| out.flush())
        .map_err(|e| format!("output: {e}"))?;
    Ok(code)
}
fn main() -> ExitCode {
    match run() {
        Ok(status) => ExitCode::from(status),
        Err(e) => {
            eprintln!("geo-loc-qc: {e}");
            ExitCode::from(2)
        }
    }
}
