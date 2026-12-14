use std::fs;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(csv: &str, args: &[&str]) -> Output {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "v{}-{}.csv",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&path, csv).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_geo-pair"))
        .arg(&path)
        .args(args)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    out
}
fn ok(csv: &str, args: &[&str]) -> String {
    let out = run(csv, args);
    assert!(
        out.status.success(),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn bad(csv: &str, args: &[&str]) {
    let out = run(csv, args);
    assert_eq!(out.status.code(), Some(2), "{csv} {args:?}");
    assert!(out.stdout.is_empty() && !out.stderr.is_empty())
}
const BASE: &str = "id,lat,lon,year\na,0,0,2020\nb,0,0,2021\n";

#[test]
fn fixture_and_reversed_input() {
    let csv = include_str!("../fixtures/views.csv");
    let args = ["--radius", "15", "--max-heading", "5"];
    let output = ok(csv, &args);
    let mut rows = csv.lines();
    let header = rows.next().unwrap();
    let rev = format!("{header}\n{}", rows.rev().collect::<Vec<_>>().join("\n"));
    assert_eq!(output, ok(&rev, &args));
    let v: Vec<_> = output.lines().collect();
    assert_eq!(v.len(), 3);
    for (row, ids, metres) in [
        (v[1], "city-a,city-b,2018,2021,", 1.1119508),
        (v[2], "east-2022,west-2024,2022,2024,", 11.119508),
    ] {
        assert!(row.starts_with(ids));
        assert!((row.split(',').nth(4).unwrap().parse::<f64>().unwrap() - metres).abs() < 1e-6);
    }
    assert!(v[2].ends_with(",2,15,5,reject"));
}
#[test]
fn zero_at_equivalent_poles_and_dateline() {
    let csv =
        "id,lat,lon,year\na,90,0,2001\nb,90,-20,2002\nc,50,180,2000\nd,50,-180,2004\ne,-90,20,2001";
    let out = ok(csv, &["--radius", "0"]);
    assert_eq!(out.lines().count(), 3);
    assert!(out.contains("c,d,2000,2004,0,,0,,allow\na,b,2001,2002,0,,0,,allow\n"));
}
#[test]
fn radius_is_inclusive_and_excludes_same_year() {
    let csv = "id,lat,lon,year\na,0,0,2000\nb,0,0.0001,2001\nc,0,0,2000\n";
    assert_eq!(ok(csv, &["--radius", "11"]).lines().count(), 1);
    let out = ok(csv, &["--radius", "12"]);
    let dist = out.lines().nth(1).unwrap().split(',').nth(4).unwrap();
    assert_eq!(ok(csv, &["--radius", dist]).lines().count(), 3);
}
#[test]
fn missing_and_heading_wrap() {
    let csv =
        "id,lat,lon,year,heading\na,0,0,2010,359.9\nb,0,0,2011,0.1\nc,0,0,2011,\nd,0,0,2011,90";
    let args = ["--radius", "1", "--max-heading", "0.2"];
    assert_eq!(ok(csv, &args).lines().count(), 2);
    assert!(ok(csv, &args).contains("0,0.2,1,0.2,reject"));
    assert_eq!(
        ok(
            csv,
            &[
                "--radius",
                "1",
                "--max-heading",
                "0.2",
                "--missing-heading",
                "allow"
            ]
        )
        .lines()
        .count(),
        3
    );
    assert_eq!(ok(csv, &["--radius", "1"]).lines().count(), 4);
    assert_eq!(ok(BASE, &args).lines().count(), 1);
}
#[test]
fn quoted_ids_sorted_by_decoded_value_bom_crlf() {
    let csv =
        "\u{feff}year,lon,id,lat\r\n2020,0,\"z,\"\"路\"\"\",0\r\n2020,0,a,0\r\n2021,0,b,0\r\n";
    let out = ok(csv, &["--radius", "1"]);
    assert!(out.lines().nth(1).unwrap().starts_with("a,b,"));
    assert!(out
        .lines()
        .nth(2)
        .unwrap()
        .starts_with("\"z,\"\"路\"\"\",b,"));
}
#[test]
fn rejects_bad_records_before_output() {
    for row in [
        "b,0,0,2022",
        " b ,0,0,2024",
        ",0,0,2000",
        "c,NaN,1,2001",
        "c,-91,0,2001",
        "c,0,181,2002",
        "c,0,-inf,2004",
        "c,1,1,2002,3",
        "c,1,1,0000",
        "c,1,1,202",
        "c,1,1",
        "\"x,1,2,2003",
        "\"x\"y,0,0,2001",
        "x\"x,0,0,2001",
    ] {
        bad(&format!("{BASE}{row}"), &["--radius", "1"]);
    }
    for h in ["NaN", "-1", "360", "inf"] {
        bad(
            &format!("id,lat,lon,year,heading\na,0,0,2021,{h}"),
            &["--radius", "1"],
        )
    }
}
#[test]
fn dates_and_schema() {
    for date in [
        "2023-02-29",
        "1900-02-29",
        "2024-04-31",
        "2024-13-01",
        "2020-00-01",
        "2001-02-00",
        "1999-1-1",
        "2020-+1-02",
        "中文",
    ] {
        bad(
            &format!("id,date,lat,lon\na,{date},0,0"),
            &["--radius", "1"],
        )
    }
    ok("id,date,lat,lon\na,2000-02-29,1,0", &["--radius", "1"]);
    for header in [
        "",
        "id,lat,lon",
        "id,lon,lon,year",
        "id,date,year,lat,lon",
        "id,lat,lon,year,extra",
    ] {
        bad(header, &["--radius", "1"])
    }
}
#[test]
fn invalid_options() {
    for args in [
        "",
        "--radius",
        "--radius -1",
        "--radius inf",
        "--radius 1 --max-heading NaN",
        "--radius 1 --max-heading 181",
        "--radius 1 --max-heading -1",
        "--radius 1 --missing-heading allow",
        "--radius 1 --max-heading 1 --missing-heading maybe",
        "--radius 1 --radius 2",
        "--radius 1 --other 1",
    ] {
        bad(BASE, &args.split_whitespace().collect::<Vec<_>>())
    }
}
#[test]
fn exact_antipodes_are_finite() {
    let out = ok(
        "id,lat,lon,year\na,0,0,2020\nb,0,180,2021",
        &["--radius", "21000000"],
    );
    let d = out
        .lines()
        .nth(1)
        .unwrap()
        .split(',')
        .nth(4)
        .unwrap()
        .parse::<f64>()
        .unwrap();
    assert!((d - std::f64::consts::PI * 6371008.8).abs() < 1e-7)
}
