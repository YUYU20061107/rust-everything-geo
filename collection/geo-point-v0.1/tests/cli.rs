use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);
const SAMPLE: &[u8] = include_bytes!("../fixtures/sample.las");
struct Input(PathBuf);
impl Input {
    fn new(b: &[u8]) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("geo-point-test-{}-{id}", std::process::id()));
        fs::create_dir(&p).unwrap();
        fs::write(p.join("data.las"), b).unwrap();
        Self(p)
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_geo-point"))
            .arg(self.0.join("data.las"))
            .args(args)
            .output()
            .unwrap()
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn good(b: &[u8], args: &[&str]) -> String {
    let in_file = Input::new(b);
    let o = in_file.run(args);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(fs::read(in_file.0.join("data.las")).unwrap(), b);
    String::from_utf8(o.stdout).unwrap()
}
fn bad(b: &[u8], args: &[&str]) {
    let o = Input::new(b).run(args);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(o.stdout.is_empty() && !o.stderr.is_empty(), "{o:?}");
}
fn put(b: &mut [u8], i: usize, val: &[u8]) {
    b[i..i + val.len()].copy_from_slice(val)
}
#[test]
fn exact_fixture_json_and_flags() {
    let s = good(SAMPLE, &[]);
    assert_eq!(s, include_str!("../fixtures/expected.json"));
    assert!(s.contains(r#""selected_points":6,"bounds":[98.0, -43.0, 9.5, 103.0, -36.0, 12.0]"#));
    assert!(s.contains(r#""selected_flags":{"synthetic":2,"key_point":2,"withheld":2}"#));
    assert!(s.contains(r#""header_bounds_match":true"#));
}
#[test]
fn inclusive_windows_and_withheld() {
    for (args, n) in [
        (vec!["--bbox", "99,-43,101,-36"], 4),
        (vec!["--bbox", "99,-43,101,-36", "--exclude-withheld"], 3),
        (vec!["--bbox", "101,-36,9.5,101,-36,9.5"], 1),
        (
            vec!["--exclude-withheld", "--bbox", "101,-36,12,101,-36,12"],
            0,
        ),
        (vec!["--exclude-withheld"], 4),
    ] {
        let s = good(SAMPLE, &args);
        assert!(
            s.contains(&format!(r#""total_points":6,"selected_points":{n},"#)),
            "{s}"
        );
        if n == 0 {
            assert!(s.contains(r#""bounds":null"#));
        }
        assert!(s.contains(r#""file_bounds":[98.0, -43.0, 9.5, 103.0, -36.0, 12.0]"#));
    }
}
#[test]
fn malformed_windows() {
    for b in [
        "2,1,0,4",
        "0,0,1,2,3",
        "0,0,NaN,1",
        "1,1,2,inf",
        "0,0,1,1,1,0",
        "0,,1,1",
    ] {
        bad(SAMPLE, &["--bbox", b]);
    }
    bad(SAMPLE, &["--bbox"]);
    bad(SAMPLE, &["--exclude-withheld", "--exclude-withheld"]);
    bad(SAMPLE, &["--xyz"]);
}
#[test]
fn all_supported_formats_with_extra_stride_and_vlr() {
    for (fmt, len) in [(0u8, 20u16), (1, 28), (2, 26), (3, 34)] {
        let mut b = SAMPLE[..227].to_vec();
        let stride = len + 3;
        b[104] = fmt;
        put(&mut b, 105, &stride.to_le_bytes());
        let start = 227 + 54 + 3 + 2;
        put(&mut b, 96, &(start as u32).to_le_bytes());
        put(&mut b, 100, &1u32.to_le_bytes());
        b.resize(start, 0);
        put(&mut b, 227 + 2, b"test");
        put(&mut b, 227 + 20, &3u16.to_le_bytes());
        for p in SAMPLE[227..].chunks_exact(20) {
            b.extend_from_slice(p);
            b.resize(b.len() + stride as usize - 20, 0);
        }
        let s = good(&b, &[]);
        assert!(s.contains(&format!(r#""point_format":{fmt},"record_length":{stride}"#)));
        assert!(s.contains(r#""header_bounds_match":true"#));
        assert!(s.contains(r#""header_returns_match":true"#));
        put(&mut b, 105, &(len - 1).to_le_bytes());
        bad(&b, &[]);
    }
}
#[test]
fn reject_truncation_inconsistent_stride_laz_bad_versions() {
    for len in [0, 19, 226, 227, 230, SAMPLE.len() - 1] {
        bad(&SAMPLE[..len], &[])
    }
    for (i, changed) in [
        (0, 0),
        (25, 4),
        (104, 4),
        (104, 0x80),
        (104, 0x40),
        (105, 19),
        (94, 200),
        (96, 0),
        (100, 1),
        (107, 5),
        (107, 7),
    ] {
        let mut b = SAMPLE.to_vec();
        b[i] = changed;
        bad(&b, &[]);
    }
    let mut b = SAMPLE.to_vec();
    b.push(0);
    bad(&b, &[]);
}
#[test]
fn reject_vlr_overruns_and_laszip_marker() {
    let mut b = SAMPLE[..227].to_vec();
    b.resize(281, 0);
    b.extend_from_slice(&SAMPLE[227..]);
    put(&mut b, 96, &281u32.to_le_bytes());
    put(&mut b, 100, &1u32.to_le_bytes());
    put(&mut b, 247, &1u16.to_le_bytes());
    bad(&b, &[]);
    put(&mut b, 247, &0u16.to_le_bytes());
    put(&mut b, 229, b"laszip encoded");
    bad(&b, &[]);
}
#[test]
fn reject_bad_metadata_or_nonfinite_xyz() {
    for (pos, v) in [
        (131, 0.0f64),
        (139, -0.001),
        (147, f64::MAX),
        (155, f64::NAN),
        (171, f64::INFINITY),
        (187, 104.),
        (219, f64::NEG_INFINITY),
    ] {
        let mut b = SAMPLE.to_vec();
        put(&mut b, pos, &v.to_le_bytes());
        bad(&b, &[]);
    }
}
#[test]
fn bad_return_flags_and_stale_bounds_are_reported_not_used_for_filtering() {
    let mut b = SAMPLE.to_vec();
    put(&mut b, 179, &100f64.to_le_bytes());
    b[227 + 14] = 0;
    let s = good(&b, &["--bbox", "103,-39,103,-39"]);
    for term in [
        r#""selected_points":1"#,
        r#""header_bounds_match":false"#,
        r#""header_returns_match":false"#,
        r#""invalid_return_records":1"#,
    ] {
        assert!(s.contains(term), "{s}")
    }
}
#[test]
fn empty_file_is_distinct_from_empty_crop() {
    let mut b = SAMPLE[..227].to_vec();
    b[107..131].fill(0);
    b[179..227].fill(0);
    let s = good(&b, &[]);
    assert!(s.contains(r#""total_points":0,"selected_points":0,"bounds":null"#));
    assert!(s.contains(r#""header_bounds_match":null"#));
}
