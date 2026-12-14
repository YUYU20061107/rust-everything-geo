mod paired;
mod raster;
mod receipt;
use raster::{Grid, Raster, Res, ND};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
const HELP:&str="geo-composite ITEMS.json OUT.tif --start YYYY-MM-DD --end YYYY-MM-DD --bbox W,S,E,N [--band B04] [--qa SCL] [--paired-band B08 [--tie-break first|id]]\nLocal STAC FeatureCollection. UTC [start,end); bbox selects whole scenes, not a crop. SCL 4,5,6 accepted. Writes OUT.tif.json lineage.\nPaired mode: nearest observed spectrum to median in comparable raw units; OUT.tif.provenance.tif = scene index, shared count.\ngeo-composite --verify OUT.tif.json   Check trusted receipts from the original invocation directory.";
fn asset(base: &Path, href: &str) -> Res<PathBuf> {
    let p = base.join(href);
    if href.contains("://") || !p.is_file() {
        return Err(format!("Expected local asset: {href}"));
    }
    Ok(p)
}
fn midpoint(v: &mut [f64]) -> f64 {
    assert!(!v.is_empty());
    v.sort_unstable_by(f64::total_cmp);
    let i = v.len() / 2;
    if v.len() % 2 == 0 {
        v[i - 1].midpoint(v[i])
    } else {
        v[i]
    }
}
fn median(v: &mut [f64]) -> Res<f64> {
    if v.is_empty() {
        return Ok(ND);
    }
    let a = midpoint(v);
    if !(a as f32).is_finite() || a as f32 == ND as f32 {
        return Err("Output Float32 overflow or NoData collision".into());
    }
    Ok(a)
}
struct Scene {
    id: String,
    data: Raster,
    scl: Raster,
    paired: Option<Raster>,
}
fn composite(scenes: &[Scene], g: &Grid, out: &Path) -> Res<(u64, u64)> {
    let dst = Raster::create(out, g)?;
    let w = g.w as usize;
    let mut row = vec![0.; w];
    let mut qa = vec![0.; w];
    let mut mask = vec![0; w];
    let mut pixels = vec![Vec::with_capacity(scenes.len()); w];
    let (mut valid, mut contributions) = (0u64, 0u64);
    for y in 0..g.h {
        for Scene {
            data: band, scl, ..
        } in scenes
        {
            band.read(y, &mut row, &mut mask)?;
            scl.read(y, &mut qa, &mut mask)?;
            for x in 0..w {
                if row[x].is_finite() && [4., 5., 6.].contains(&qa[x]) {
                    pixels[x].push(row[x]);
                    contributions += 1
                }
            }
        }
        for x in 0..w {
            if !pixels[x].is_empty() {
                valid += 1
            }
            row[x] = median(&mut pixels[x])?;
            pixels[x].clear()
        }
        dst.write(1, y, &mut row)?;
    }
    dst.finish()?;
    Ok((valid, contributions))
}
// Reserve each file exclusively. On error, remove only our own reservations.
#[derive(Default)]
struct Reservations(Vec<PathBuf>);
impl Reservations {
    fn reserve(&mut self, path: &Path) -> Res<fs::File> {
        let handle = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("Cannot reserve {}: {e}", path.display()))?;
        self.0.push(path.to_owned());
        Ok(handle)
    }
}
impl Drop for Reservations {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}
fn run() -> Res<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.iter().any(|x| x == "--help" || x == "-h") {
        println!("{HELP}");
        return Ok(());
    }
    if args.len() == 2 && args[0] == "--verify" {
        return receipt::verify(Path::new(&args[1]));
    }
    if args.len() < 8 || args.len() % 2 != 0 {
        return Err(HELP.into());
    }
    let mut opt = HashMap::new();
    for pair in args[2..].chunks(2) {
        let k = pair[0].as_str();
        if ![
            "--start",
            "--end",
            "--bbox",
            "--band",
            "--qa",
            "--paired-band",
            "--tie-break",
        ]
        .contains(&k)
            || opt.insert(k, pair[1].as_str()).is_some()
        {
            return Err(HELP.into());
        }
    }
    let start = *opt.get("--start").ok_or(HELP)?;
    let end = *opt.get("--end").ok_or(HELP)?;
    let bbox = *opt.get("--bbox").ok_or(HELP)?;
    let band = *opt.get("--band").unwrap_or(&"B04");
    let qa = *opt.get("--qa").unwrap_or(&"SCL");
    let pair = *opt.get("--paired-band").unwrap_or(&"");
    if opt.contains_key("--paired-band") && (pair.is_empty() || band == pair || qa == pair) {
        return Err("Provide a distinct non-empty paired band key".into());
    }
    let tie = *opt.get("--tie-break").unwrap_or(&"first");
    if (pair.is_empty() && opt.contains_key("--tie-break")) || !matches!(tie, "first" | "id") {
        return Err("--tie-break first|id requires --paired-band".into());
    }
    if band.is_empty() || qa.is_empty() {
        return Err("Band and QA keys must be nonempty".into());
    }
    if band == qa {
        return Err("band and qa keys must differ".into());
    }
    let input = Path::new(&args[0]);
    let out = Path::new(&args[1]);
    let meta = PathBuf::from(format!("{}.json", args[1]));
    let provenance = PathBuf::from(format!("{}.provenance.tif", args[1]));
    let base = input.parent().ok_or("Expected a catalog filename")?;
    let mut hashes = receipt::Inputs::default();
    hashes.add(input)?;
    let mut spectral_unit: Option<String> = None;
    let params = [
        "--arg", "start", start, "--arg", "end", end, "--arg", "bbox", bbox, "--arg", "band", band,
        "--arg", "qa", qa, "--arg", "pair", pair,
    ];
    let selected = Command::new("jq")
        .arg("-rs")
        .args(params)
        .arg(include_str!("select.jq"))
        .stdin(fs::File::open(input).map_err(|e| e.to_string())?)
        .output()
        .map_err(|e| format!("jq: {e}"))?;
    if !selected.status.success() {
        return Err(String::from_utf8_lossy(&selected.stderr).into_owned());
    }
    let rows = String::from_utf8(selected.stdout).map_err(|e| e.to_string())?;
    let mut scenes = Vec::new();
    let mut grid = None;
    let mut ids = HashSet::new();
    for line in rows.lines() {
        let f: Vec<_> = line.split('\t').collect();
        if f.len() != 4 + 7 * usize::from(!pair.is_empty()) || !ids.insert(f[0]) {
            return Err("Duplicate or invalid Item id".into());
        }
        for href in &f[2..if pair.is_empty() { 4 } else { 5 }] {
            hashes.add(&asset(base, href)?)?;
        }
        let (data, g) = Raster::open(&asset(base, f[2])?, grid.as_ref())?;
        let (scl, _) = Raster::open(&asset(base, f[3])?, Some(&g))?;
        let paired = if pair.is_empty() {
            None
        } else {
            Some(Raster::open(&asset(base, f[4])?, Some(&g))?.0)
        };
        data.hash_dependencies(&mut hashes)?;
        scl.hash_dependencies(&mut hashes)?;
        if let Some(ref second) = paired {
            second.hash_dependencies(&mut hashes)?;
            data.check_stac_nodata(f[8])?;
            second.check_stac_nodata(f[9])?;
            scl.check_stac_nodata(f[10])?;
            for unit in [data.unit(f[5])?, second.unit(f[6])?] {
                if let Some(ref existing) = spectral_unit {
                    if unit != *existing {
                        return Err(format!("Incompatible or partially declared spectral units: {existing:?} versus {unit:?}"));
                    }
                } else {
                    spectral_unit = Some(unit);
                }
            }
            let category_unit = scl.unit(f[7])?;
            if !matches!(
                category_unit.as_str(),
                "" | "1" | "category" | "class" | "dimensionless" | "unitless"
            ) {
                return Err("Invalid QA units: expected unscaled category codes".into());
            }
            data.check_paired_asset(f[2])?;
            second.check_paired_asset(f[4])?;
            scl.check_paired_asset(f[3])?;
        }
        grid = Some(g);
        scenes.push(Scene {
            id: f[0].to_string(),
            data,
            scl,
            paired,
        });
    }
    let g = grid.ok_or("No STAC items matched date and bbox")?;
    // Refuse orphan sidecars that could mask or reinterpret a new output.
    for p in [out, provenance.as_path()]
        .iter()
        .take(if pair.is_empty() { 1 } else { 2 })
    {
        receipt::check_sidecars(p, |_| false)?;
    }
    let mut files = Reservations::default();
    files.reserve(out)?;
    let mut manifest = files.reserve(&meta)?;
    let (valid, n) = if pair.is_empty() {
        composite(&scenes, &g, out)?
    } else {
        files.reserve(&provenance)?;
        paired::compose(&scenes, &g, out, &provenance, [band, pair], tie == "id")?
    };
    let outputs = if pair.is_empty() {
        vec![out]
    } else {
        vec![out, provenance.as_path()]
    };
    let mut lines = hashes.seal(&outputs)?;
    for row in rows.lines() {
        lines.push_str("S\t");
        lines.push_str(row);
        lines.push('\n');
    }
    let result = (|| -> std::io::Result<()> {
        let mut child = Command::new("jq")
            .arg("-Rs")
            .args(params)
            .args([
                "--arg",
                "version",
                concat!("geo-composite ", env!("CARGO_PKG_VERSION")),
                "--arg",
                "unit",
                spectral_unit.as_deref().unwrap_or(""),
                "--arg",
                "tie",
                tie,
                "--arg",
                "prov",
                provenance.file_name().unwrap().to_str().unwrap(),
                "--arg",
                "input",
                &args[0],
                "--arg",
                "wkt",
                &g.wkt,
                "--argjson",
                "shape",
                &format!("[{},{}]", g.h, g.w),
                "--argjson",
                "gt",
                &format!("{:?}", g.gt),
                "--argjson",
                "valid",
                &valid.to_string(),
                "--argjson",
                "n",
                &n.to_string(),
            ])
            .arg(include_str!("manifest.jq"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(lines.as_bytes())?;
        let r = child.wait_with_output()?;
        if !r.status.success() {
            return Err(std::io::Error::other("jq manifest generation failed"));
        }
        manifest.write_all(&r.stdout)?;
        manifest.flush()
    })();
    drop(manifest);
    result.map_err(|e| e.to_string())?;
    files.0.clear();
    println!(
        "{} scenes, {} valid pixels, {} valid samples -> {}",
        scenes.len(),
        valid,
        n,
        out.display()
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("geo-composite: {e}");
        std::process::exit(1)
    }
}
