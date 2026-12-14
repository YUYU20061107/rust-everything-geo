//! Read-only, one-pass LAS 1.2 audit. No unsafe code or third-party crates.
#![forbid(unsafe_code)]
use std::{
    env,
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};
const HELP:&str="geo-point INPUT.las [--bbox xmin,ymin,xmax,ymax | --bbox xmin,ymin,zmin,xmax,ymax,zmax] [--exclude-withheld]\nLAS 1.2, uncompressed point formats 0..3. Inclusive limits in file coordinates after scale + offset. Read-only: JSON statistics to stdout; no CRS inference/reprojection or LAS rewrite.";
const HEADER: usize = 227;
const VLR: u64 = 54;
const MIN_RECORD: [usize; 4] = [20, 28, 26, 34];
type Res<T> = Result<T, String>;
type Bounds = [f64; 6];

fn parse_bbox(arg: &str) -> Res<Vec<f64>> {
    let vals = arg
        .split(',')
        .map(|x| {
            x.trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| "bbox values must be finite numbers".to_string())
        })
        .collect::<Res<Vec<_>>>()?;
    if !matches!(vals.len(), 4 | 6) {
        return Err("bbox requires 4 or 6 values".into());
    }
    let d = vals.len() / 2;
    if (0..d).any(|i| vals[i] > vals[i + d]) {
        return Err("bbox minimum exceeds maximum".into());
    }
    Ok(vals)
}
struct Query {
    path: PathBuf,
    bbox: Option<Vec<f64>>,
    exclude_withheld: bool,
}
impl Query {
    fn parse() -> Res<Self> {
        let mut args = env::args_os().skip(1);
        let path = PathBuf::from(args.next().ok_or(HELP)?);
        let mut bbox = None;
        let mut exclude_withheld = false;
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--bbox") if bbox.is_none() => {
                    let raw = args.next().ok_or("missing bbox")?;
                    bbox = Some(parse_bbox(raw.to_str().ok_or("invalid bbox")?)?);
                }
                Some("--exclude-withheld") if !exclude_withheld => exclude_withheld = true,
                _ => return Err(format!("unknown or repeated option: {arg:?}")),
            }
        }
        Ok(Query {
            path,
            bbox,
            exclude_withheld,
        })
    }
    fn contains(&self, xyz: [f64; 3], flags: u8) -> bool {
        if self.exclude_withheld && (flags & 0x80) != 0 {
            return false;
        }
        match &self.bbox {
            None => true,
            Some(b) => {
                let d = b.len() / 2;
                (0..d).all(|j| b[j] <= xyz[j] && xyz[j] <= b[d + j])
            }
        }
    }
}
// Called only with fixed offsets within already validated complete buffers.
fn le<const N: usize>(b: &[u8], index: usize) -> [u8; N] {
    b[index..index + N].try_into().expect("fixed LAS field")
}
fn i32le(b: &[u8], i: usize) -> i32 {
    i32::from_le_bytes(le(b, i))
}
fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(le(b, i))
}
fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(le(b, i))
}
fn f64le(b: &[u8], i: usize) -> f64 {
    f64::from_le_bytes(le(b, i))
}
struct Header {
    fmt: u8,
    len: usize,
    points: u32,
    scale: [f64; 3],
    offset: [f64; 3],
    bounds: Bounds,
    returns: [u32; 5],
}
fn open(path: &Path) -> Res<(BufReader<File>, Header)> {
    let meta = path
        .metadata()
        .map_err(|e| format!("input metadata: {e}"))?;
    if !meta.is_file() {
        return Err("input must be a local regular file".into());
    }
    let f = File::open(path).map_err(|e| format!("open input: {e}"))?;
    let size = f.metadata().map_err(|e| format!("file size: {e}"))?.len();
    let mut r = BufReader::with_capacity(65536, f);
    let mut h = [0u8; HEADER];
    r.read_exact(&mut h)
        .map_err(|e| format!("truncated LAS header: {e}"))?;
    if &h[..4] != b"LASF" {
        return Err("invalid LASF signature".into());
    }
    if (h[24], h[25]) != (1, 2) {
        return Err(format!(
            "only LAS 1.2 supported (file: {}.{})",
            h[24], h[25]
        ));
    }
    let fmt = h[104];
    if fmt & 0xc0 != 0 {
        return Err("compressed LAZ or reserved format flags are unsupported".into());
    }
    let min = *MIN_RECORD
        .get(fmt as usize)
        .ok_or("LAS 1.2 point format must be 0..3")?;
    let len = usize::from(u16le(&h, 105));
    if len < min {
        return Err(format!(
            "point record shorter than {min} bytes for format {fmt}"
        ));
    }
    let header_size = u64::from(u16le(&h, 94));
    let point_start = u64::from(u32le(&h, 96));
    let nvlr = u64::from(u32le(&h, 100));
    let points = u32le(&h, 107);
    if header_size < HEADER as u64 || header_size > point_start || point_start > size {
        return Err("invalid header size or point-data offset".into());
    }
    // u32 record count * u16 stride plus u32 start cannot overflow u64.
    let end = point_start + u64::from(points) * len as u64;
    if end > size {
        return Err(format!(
            "truncated point data: need {end} bytes, found {size}"
        ));
    }
    if end < size {
        return Err("unexplained trailing bytes: verify declared point count/record length".into());
    }
    if nvlr > (point_start - header_size) / VLR {
        return Err("VLR headers overlap point data".into());
    }
    let mut position = header_size;
    r.seek(SeekFrom::Start(position))
        .map_err(|e| format!("VLR seek: {e}"))?;
    for _ in 0..nvlr {
        if position + VLR > point_start {
            return Err("VLR header overlaps point data".into());
        }
        let mut raw = [0; VLR as usize];
        r.read_exact(&mut raw)
            .map_err(|e| format!("VLR header: {e}"))?;
        if raw[2..18].starts_with(b"laszip encoded") {
            return Err("LASzip VLR unsupported".into());
        }
        position += VLR + u64::from(u16le(&raw, 20));
        if position > point_start {
            return Err("VLR payload overlaps point data".into());
        }
        r.seek_relative(i64::from(u16le(&raw, 20)))
            .map_err(|e| format!("VLR payload: {e}"))?;
    }
    r.seek(SeekFrom::Start(point_start))
        .map_err(|e| format!("point-data seek: {e}"))?;
    let scale: [f64; 3] = std::array::from_fn(|i| f64le(&h, 131 + 8 * i));
    let offset: [f64; 3] = std::array::from_fn(|i| f64le(&h, 155 + 8 * i));
    let bounds = [
        f64le(&h, 187),
        f64le(&h, 203),
        f64le(&h, 219),
        f64le(&h, 179),
        f64le(&h, 195),
        f64le(&h, 211),
    ];
    if !scale.iter().all(|v| v.is_finite() && *v > 0.) || !offset.iter().all(|v| v.is_finite()) {
        return Err("nonfinite offset or non-positive/nonfinite scale".into());
    }
    if !bounds.iter().all(|v| v.is_finite()) || (0..3).any(|i| bounds[i] > bounds[i + 3]) {
        return Err("invalid LAS header bounds".into());
    }
    let returns = std::array::from_fn(|i| u32le(&h, 111 + 4 * i));
    Ok((
        r,
        Header {
            fmt,
            len,
            points,
            scale,
            offset,
            bounds,
            returns,
        },
    ))
}
fn extend(b: &mut Option<Bounds>, xyz: [f64; 3]) {
    let [x, y, z] = xyz;
    let v = b.get_or_insert([x, y, z, x, y, z]);
    for i in 0..3 {
        v[i] = v[i].min(xyz[i]);
        v[i + 3] = v[i + 3].max(xyz[i]);
    }
}
fn opt<T: std::fmt::Debug>(v: Option<T>) -> String {
    v.map_or_else(|| "null".into(), |x| format!("{x:?}"))
}
fn audit(q: Query) -> Res<String> {
    let (mut r, h) = open(&q.path)?;
    let mut rec = vec![0; h.len];
    let mut all = None;
    let mut selected = None;
    let mut count = 0u64;
    let mut classes = [0u64; 32];
    let mut flags = [0u64; 3];
    let mut returns = [0u64; 5];
    let mut invalid_returns = 0u64;
    for idx in 0..h.points {
        r.read_exact(&mut rec)
            .map_err(|e| format!("read point {idx}: {e}"))?;
        let xyz = std::array::from_fn(|i| f64::from(i32le(&rec, 4 * i)) * h.scale[i] + h.offset[i]);
        if !xyz.iter().all(|v| v.is_finite()) {
            return Err(format!("coordinate overflow at point {idx}"));
        }
        extend(&mut all, xyz);
        let ret = rec[14] & 7;
        let total = (rec[14] >> 3) & 7;
        if (1..=5).contains(&ret) {
            returns[usize::from(ret) - 1] += 1;
        }
        if ret == 0 || ret > total || total > 5 {
            invalid_returns += 1
        }
        let cf = rec[15];
        if !q.contains(xyz, cf) {
            continue;
        }
        count += 1;
        extend(&mut selected, xyz);
        classes[usize::from(cf & 31)] += 1;
        for (i, v) in flags.iter_mut().enumerate() {
            *v += u64::from((cf >> (5 + i)) & 1);
        }
    }
    let mut extra = [0; 1];
    if r.read(&mut extra).map_err(|e| format!("EOF: {e}"))? != 0 {
        return Err("input grew during scan".into());
    }
    let checked = all.map(|b| {
        (0..6).all(|i| {
            (h.bounds[i] - b[i]).abs()
                <= (h.scale[i % 3] * 0.5).max(16. * f64::EPSILON * b[i].abs())
        })
    });
    let return_match = returns == h.returns.map(u64::from);
    Ok(format!(
        r#"{{"schema":"geo-point/0.1","las_version":"1.2","point_format":{},"record_length":{},"scale":{:?},"offset":{:?},"coordinate_space":"file_scaled_xyz","bbox":{},"exclude_withheld":{},"total_points":{},"selected_points":{},"bounds":{},"class_histogram":{:?},"selected_flags":{{"synthetic":{},"key_point":{},"withheld":{}}},"file_bounds":{},"header_bounds":{:?},"header_bounds_match":{},"file_returns_1_to_5":{:?},"header_returns_1_to_5":{:?},"header_returns_match":{},"invalid_return_records":{}}}"#,
        h.fmt,
        h.len,
        h.scale,
        h.offset,
        opt(q.bbox),
        q.exclude_withheld,
        h.points,
        count,
        opt(selected),
        classes,
        flags[0],
        flags[1],
        flags[2],
        opt(all),
        h.bounds,
        opt(checked),
        returns,
        h.returns,
        return_match,
        invalid_returns
    ))
}
fn main() -> ExitCode {
    let result = if env::args_os()
        .nth(1)
        .is_some_and(|s| s == "-h" || s == "--help")
    {
        Ok(HELP.to_string())
    } else {
        Query::parse().and_then(audit)
    };
    match result {
        Ok(text) => {
            if writeln!(io::stdout().lock(), "{text}").is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("geo-point: {e}");
            ExitCode::from(2)
        }
    }
}
