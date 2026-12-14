use std::{
    fs,
    path::Path,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
fn run(data: &str, options: &[&str], code: i32) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    fs::create_dir_all(&root).unwrap();
    let path = root.join(format!(
        "audit-{}-{}.csv",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&path, data).unwrap();
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(env!("CARGO_BIN_EXE_geo-split-audit"))
        .arg(&path)
        .args(options)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(
        status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&stderr)
    );
    if code == 2 {
        assert!(stdout.is_empty());
        assert!(!stderr.is_empty());
    } else {
        assert!(stderr.is_empty());
    }
    String::from_utf8(stdout).unwrap()
}
const LEAK: &str = include_str!("../examples/leakage.csv");
const CLEAN: &str = include_str!("../examples/clean.csv");
const ARGS: &[&str] = &["--radius-m", "25"];
#[test]
fn exact_clean_report_and_ignored_within_split_duplicates() {
    let s = run(CLEAN, ARGS, 0);
    assert_eq!(
        s.trim(),
        r#"{"schema_version":1,"status":"clean","radius_m":25,"earth_radius_m":6371008.8,"rows":4,"splits":{"test":1,"train":2,"validation":1},"group_column":"route_id","group_check":"complete","missing_group_rows":0,"cross_split_pairs":5,"near_pairs":0,"same_group_pairs":0,"both_pairs":0,"flagged_pairs":0,"findings_returned":0,"findings_truncated":false,"findings":[]}"#
    );
}
#[test]
fn dateline_and_far_group_with_overlap_counted_once() {
    let s = run(LEAK, ARGS, 1);
    assert!(s.contains(r#""group_check":"partial","missing_group_rows":1,"cross_split_pairs":8,"near_pairs":2,"same_group_pairs":2,"both_pairs":1,"flagged_pairs":3"#));
    assert!(s.contains(r#""distance_m":11.119"#));
    assert_eq!(s.matches(r#""id_a":"#).count(), 3);
    assert!(s.contains(r#""near":false,"same_group":true"#));
    assert!(s.contains(r#""near":true,"same_group":true"#));
    assert!(s.contains(r#""near":true,"same_group":false"#));
}
#[test]
fn exact_poles_and_dateline_with_zero_radius() {
    let s = run(
        "id,split,lat,lon\na,X,90,0\nb,Y,90,120\nc,X,0,-180\nd,Y,0,180\ne,X,0,179.99999\n",
        &["--radius-m", "0"],
        1,
    );
    assert!(s.contains(r#""group_column":null,"group_check":"absent","missing_group_rows":5"#));
    assert!(s.contains(r#""near_pairs":2,"same_group_pairs":0,"both_pairs":0,"flagged_pairs":2"#));
    assert_eq!(s.matches(r#""distance_m":0,"near":true"#).count(), 2);
}
#[test]
fn blanks_do_not_form_a_group_and_aliases_work() {
    for name in ["group", "route", "route_id", "group_id"] {
        let s = run(
            &format!("lat,id,split,lon,{name}\n0,a,A,0,\n1,b,B,0, \n"),
            ARGS,
            0,
        );
        assert!(s.contains(r#""group_check":"empty","missing_group_rows":2"#));
        let s = run(
            &format!("lat,id,split,lon,{name}\n0,a,A,0,r\n1,b,B,0,r\n"),
            ARGS,
            1,
        );
        assert!(s.contains(r#""near_pairs":0,"same_group_pairs":1"#));
    }
}
#[test]
fn limit_is_on_examples_only_and_sort_is_canonical() {
    let mut lines = LEAK.lines();
    let header = lines.next().unwrap();
    let reversed = format!(
        "{}\n{}\n",
        header,
        lines.rev().collect::<Vec<_>>().join("\n")
    );
    assert_eq!(run(&reversed, ARGS, 1), run(LEAK, ARGS, 1));
    let s = run(LEAK, &["--radius-m", "25", "--max-findings", "1"], 1);
    assert!(s.contains(r#""flagged_pairs":3,"findings_returned":1,"findings_truncated":true,"findings":[{"id_a":"a","split_a":"train","id_b":"b""#));
    let s = run(LEAK, &["--max-findings", "0", "--radius-m", "25"], 1);
    assert!(s.contains(
        r#""flagged_pairs":3,"findings_returned":0,"findings_truncated":true,"findings":[]"#
    ));
}
#[test]
fn rejects_invalid_records() {
    for data in [
        "",
        "id,split,lat\na,A,0\nb,B,1\n",
        "id,split,lat,lon\na,A,10,20\nb,A,10,20\n",
        "id,split,lat,lon,group,route_id\na,A,1,2,x,y\nb,B,1,2,z,w\n",
        "id,split,lat,lon,lon\na,A,1,2,2\nb,B,1,2,2\n",
    ] {
        run(data, ARGS, 2);
    }
    for row in [
        "a,B,0,1",
        "b,B,0,181",
        "b,B,-91,1",
        "b,B,NaN,1",
        "b,B,8,inf",
        "b,,0,1",
        ",B,0,1",
        "b,B,1",
        "b,B,,1",
        "b,B,\"bad,1",
        "a\"b,B,0,1",
        "b,B,0,1,extra",
    ] {
        run(&format!("id,split,lat,lon\na,A,0,0\n{row}\n"), ARGS, 2);
    }
}
#[test]
fn rejects_invalid_options() {
    for bad in ["NaN", "-1", "inf", "200000000", "bad"] {
        run(LEAK, &["--radius-m", bad], 2);
    }
    run(LEAK, &["--radius-m", "2", "--radius-m", "2"], 2);
    run(LEAK, &["--max-findings", "5"], 2);
    run(LEAK, &["--radius-m", "10", "--max-findings", "-1"], 2);
}
#[test]
fn bom_crlf_quotes_and_unicode_escaped_for_json() {
    let s = run(
        "\u{feff}id,split,lat,lon\r\n\"a,\"\"b\",X,0,0\r\n星\\河,Y,0,0\r\n",
        ARGS,
        1,
    );
    assert!(s.contains(r#""id_a":"a,\"b","split_a":"X","id_b":"星\\河""#));
}
#[test]
fn shared_group_run_counts_stay_exhaustive_under_truncation() {
    let mut s = "id,split,lat,lon,group\n".to_owned();
    for i in 0..3000 {
        s += &format!(
            "{i:04},{},0,{},r\n",
            if i < 2000 { "A" } else { "B" },
            i as f64 / 1000.
        );
    }
    let json = run(&s, &["--radius-m", "0", "--max-findings", "2"], 1);
    assert!(json.contains(r#""same_group_pairs":2000000,"both_pairs":0,"flagged_pairs":2000000"#));
    assert!(json.contains(r#""id_b":"2000""#) && json.contains(r#""id_b":"2001""#));
}
