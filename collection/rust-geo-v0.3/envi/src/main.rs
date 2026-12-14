mod raster;
use raster::Image;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};
type Res<T> = Result<T, String>;
const HELP:&str="geo-classify INPUT.tif OUTPUT.tif --k N [--merge 3:2,4:1] [--max-iter 100] [--sample-values raw|physical]\nDeterministic K-means on all bands; nonidentity GDAL scale/offset requires an explicit sample-values choice; 1-based labels, NoData=0. Writes OUTPUT.tif.json and prints the report. Existing files are never replaced. A nonstationary result at the iteration cap fails without outputs.";
#[derive(Clone, Copy)]
enum SampleValues {
    IdentityOnly,
    Raw,
    Physical,
}
impl SampleValues {
    fn prepare(self, img: &mut Image) -> Res<()> {
        match self {
            Self::IdentityOnly => {
                if let Some((i, (scale, offset))) = img
                    .scales
                    .iter()
                    .zip(&img.offsets)
                    .enumerate()
                    .find(|(_, (&s, &o))| s != 1. || o != 0.)
                {
                    return Err(format!("band {} has GDAL scale={scale}, offset={offset}; choose --sample-values raw (stored values) or --sample-values physical (raw * scale + offset)",i+1));
                }
            }
            Self::Raw => (),
            Self::Physical => {
                // All bands have contributed to the raw mask before any conversion.
                for (row, &valid) in img.samples.chunks_exact_mut(img.dim).zip(&img.valid) {
                    if !valid {
                        continue;
                    }
                    for (i, value) in row.iter_mut().enumerate() {
                        *value = *value * img.scales[i] + img.offsets[i];
                        if !value.is_finite() {
                            return Err(format!("non-finite physical sample on band {}", i + 1));
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn mode(self) -> &'static str {
        if matches!(self, Self::Physical) {
            "physical"
        } else {
            "raw"
        }
    }
    fn policy(self) -> &'static str {
        if matches!(self, Self::IdentityOnly) {
            "identity-only"
        } else {
            "explicit"
        }
    }
}
struct Params {
    values: SampleValues,
    input: String,
    output: String,
    k: usize,
    cap: usize,
    remap: Vec<u16>,
}
fn parse(args: &[String]) -> Res<Params> {
    if args.len() < 4 || args.len() % 2 != 0 {
        return Err(HELP.into());
    }
    let mut k = 0;
    let mut cap = 100;
    let mut values = SampleValues::IdentityOnly;
    let mut merge = None;
    let mut seen = std::collections::HashSet::new();
    for pair in args[2..].chunks_exact(2) {
        if !seen.insert(&pair[0]) {
            return Err(format!("repeated option {}", pair[0]));
        }
        match pair[0].as_str() {
            "--k" => k = pair[1].parse().map_err(|_| "invalid k")?,
            "--max-iter" => cap = pair[1].parse().map_err(|_| "invalid max-iter")?,
            "--sample-values" => {
                values = match pair[1].as_str() {
                    "raw" => SampleValues::Raw,
                    "physical" => SampleValues::Physical,
                    _ => return Err("expected --sample-values raw|physical".into()),
                }
            }
            "--merge" => merge = Some(&pair[1]),
            _ => return Err(HELP.into()),
        }
    }
    if !(1..=256).contains(&k) || !(1..=10000).contains(&cap) {
        return Err("require --k 1..256 and --max-iter 1..10000".into());
    }
    let mut remap: Vec<_> = (0..=k as u16).collect();
    if let Some(spec) = merge {
        for item in spec.split(',') {
            let (a, b) = item
                .split_once(':')
                .ok_or("expected --merge source:target,...")?;
            let class = |s: &str| {
                s.parse::<usize>()
                    .ok()
                    .filter(|x| (1..=k).contains(x))
                    .ok_or("merge class outside 1..k")
            };
            let (src, dst) = (class(a)?, class(b)?);
            if src == dst || remap[src] != src as u16 {
                return Err("duplicate or self merge".into());
            }
            remap[src] = dst as u16;
        }
        if remap.iter().any(|&dst| remap[dst as usize] != dst) {
            return Err("merge directly to final targets; no chains or cycles".into());
        }
    }
    Ok(Params {
        values,
        input: args[0].clone(),
        output: args[1].clone(),
        k,
        cap,
        remap,
    })
}
// Avoid squaring tiny distances to zero. Samples are bounded in magnitude for
// overflow protection, but may legitimately include subnormal differences.
fn distance(x: &[f64], y: &[f64]) -> f64 {
    x.iter().zip(y).fold(0_f64, |r, (a, b)| r.hypot(a - b))
}
fn winner(x: &[f64], centers: &[Vec<f64>]) -> usize {
    let mut best = f64::INFINITY;
    let mut result = 0;
    for (c, center) in centers.iter().enumerate() {
        let r = distance(x, center);
        if r < best {
            best = r;
            result = c;
        }
    }
    result
}
#[derive(Clone, Copy, Default)]
struct Sum {
    total: f64,
    correction: f64,
}
impl Sum {
    fn add(&mut self, x: f64) {
        let t = self.total + x;
        self.correction += if self.total.abs() >= x.abs() {
            (self.total - t) + x
        } else {
            (x - t) + self.total
        };
        self.total = t;
    }
    fn mean(self, n: usize) -> f64 {
        (self.total + self.correction) / n as f64
    }
}
struct Fit {
    labels: Vec<u16>,
    centers: Vec<Vec<f64>>,
    iterations: usize,
    converged: bool,
}
fn classify(img: &Image, p: &Params) -> Res<Fit> {
    let n = img.valid.len();
    let valid = img.valid.iter().filter(|&&v| v).count();
    if valid < p.k {
        return Err("not enough valid pixels for k".into());
    }
    let d = img.dim;
    let pixels = || {
        img.samples
            .chunks_exact(d)
            .enumerate()
            .filter(|(i, _)| img.valid[*i])
    };
    if pixels().any(|(_, v)| v.iter().any(|x| x.abs() > 1e140)) {
        return Err("rescale extreme values to avoid overflow".into());
    }
    let mut centers = vec![pixels().next().unwrap().1.to_vec()];
    // Maximin seeds; deterministic tie resolution in row-major order.
    if p.k > 1 {
        let mut nearest = vec![f64::INFINITY; n];
        while centers.len() < p.k {
            let mut best = 0.;
            let mut seed = None;
            for (i, x) in pixels() {
                nearest[i] = nearest[i].min(distance(x, centers.last().unwrap()));
                if nearest[i] > best {
                    seed = Some(x);
                    best = nearest[i];
                }
            }
            centers.push(seed.ok_or("fewer distinct spectra than k")?.to_vec());
        }
    }
    let mut labels = vec![0u16; n];
    for iteration in 1..=p.cap {
        let mut changed = false;
        let mut sums = vec![vec![Sum::default(); d]; p.k];
        let mut counts = vec![0usize; p.k];
        for (i, x) in pixels() {
            let winner = winner(x, &centers);
            let label = (winner + 1) as u16;
            changed |= labels[i] != label;
            labels[i] = label;
            counts[winner] += 1;
            for (a, b) in sums[winner].iter_mut().zip(x) {
                a.add(*b);
            }
        }
        for ((center, sum), &count) in centers.iter_mut().zip(sums).zip(&counts) {
            if count == 0 {
                return Err("empty cluster; reduce k or rescale bands".into());
            }
            for (value, acc) in center.iter_mut().zip(sum) {
                *value = acc.mean(count);
            }
        }
        if !changed || iteration == p.cap {
            // At cap, the latest update may still have shifted the boundary.
            // A read-only pass can certify a fixed point without another update.
            if changed && pixels().any(|(i, x)| winner(x, &centers) + 1 != labels[i] as usize) {
                return Err(format!(
                    "did not converge after {} updates; increase --max-iter; no results published",
                    p.cap
                ));
            }
            return Ok(Fit {
                labels,
                centers,
                iterations: iteration,
                converged: true,
            });
        }
    }
    unreachable!()
}
// GDAL can interpret pre-existing files next to a new TIFF as an
// external mask, old overviews, or metadata belonging to that TIFF.
fn guard(output: &str, report: &str) -> Res<()> {
    for suffix in ["", ".msk", ".aux.xml", ".ovr", ".msk.aux.xml"] {
        let candidate = format!("{output}{suffix}");
        absent(&candidate)?;
    }
    absent(report)
}
fn absent(path: &str) -> Res<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(format!("output or sidecar already exists: {path}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot inspect {path}: {e}")),
    }
}
struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn publish(
    img: &Image,
    labels: &mut [u16],
    output: &str,
    report_path: &str,
    report: &str,
) -> Res<()> {
    let parent = Path::new(output).parent().ok_or("invalid output path")?;
    let tick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let tmp = parent.join(format!(".geo-classify-{}-{tick}", std::process::id()));
    fs::create_dir(&tmp).map_err(|e| format!("cannot stage results: {e}"))?;
    let stage = Stage(tmp);
    let raster = stage.0.join("labels.tif");
    let json = stage.0.join("report.json");
    img.save(raster.to_str().ok_or("invalid output path")?, labels)?;
    if fs::read_dir(&stage.0).map_err(|e| e.to_string())?.count() != 1 {
        return Err(
            "output needs additional GDAL sidecars; refusing incomplete publication".into(),
        );
    }
    let mut f = fs::File::create_new(&json).map_err(|e| e.to_string())?;
    writeln!(f, "{report}")
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())?;
    drop(f);
    guard(output, report_path)?;
    fs::hard_link(&raster, output).map_err(|e| format!("cannot publish raster: {e}"))?;
    if let Err(e) = fs::hard_link(&json, report_path) {
        fs::remove_file(output)
            .map_err(|r| format!("cannot publish report: {e}; raster rollback failed: {r}"))?;
        return Err(format!("cannot publish report: {e}"));
    }
    Ok(())
}
fn run(args: &[String]) -> Res<()> {
    let p = parse(args)?;
    let report_path = format!("{}.json", p.output);
    guard(&p.output, &report_path)?;
    let mut img = Image::load(&p.input)?;
    p.values.prepare(&mut img)?;
    let mut fit = classify(&img, &p)?;
    let mut before = vec![0usize; p.k];
    let mut after = vec![0usize; p.k];
    for id in &mut fit.labels {
        if *id != 0 {
            before[*id as usize - 1] += 1;
            *id = p.remap[*id as usize];
            after[*id as usize - 1] += 1;
        }
    }
    let valid = before.iter().sum::<usize>();
    let report = format!(
        r#"{{
  "algorithm":"lloyd-kmeans","initialization":"row-major-first-then-farthest","tie":"lowest-label",
  "samples":"all bands; raw mask before conversion; Euclidean distance",
  "software":"geo-classify 0.3.0","fixed_point_verified":true,"area_or_point":"{}",
  "sample_values":"{}","sample_policy":"{}","band_scales":{:?},"band_offsets":{:?},
  "width":{},"height":{},"bands":{},"geotransform":{:?},
  "k":{},"max_iter":{},"iterations":{},"converged":{},
  "nodata":0,"nodata_pixels":{},"valid_pixels":{},
  "class_ids":{:?},"centers_before_merge":{:?},
  "pixel_counts_before_merge":{:?},"merge_targets":{:?},"pixel_counts":{:?}
}}"#,
        img.area_or_point,
        p.values.mode(),
        p.values.policy(),
        img.scales,
        img.offsets,
        img.width,
        img.height,
        img.dim,
        img.transform,
        p.k,
        p.cap,
        fit.iterations,
        fit.converged,
        fit.labels.len() - valid,
        valid,
        (1..=p.k).collect::<Vec<_>>(),
        fit.centers,
        before,
        &p.remap[1..],
        after
    );
    publish(&img, &mut fit.labels, &p.output, &report_path, &report)?;
    println!("{report}");
    Ok(())
}
fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "--help" || s == "-h") {
        println!("{HELP}");
        return;
    }
    if let Err(e) = run(&args) {
        eprintln!("geo-classify: {e}");
        std::process::exit(2)
    }
}
