use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const HEADER: &str = "id,role,ref_x,ref_y,ref_z,est_x,est_y,est_z";
const BASE: [&str; 10] = [
    "--frame",
    "LOCAL_SITE_A",
    "--units",
    "m",
    "--max-h-p95",
    "5",
    "--max-v-p95",
    "3",
    "--min-check",
    "3",
];
fn run(input: &Path, options: &[&str], code: i32) -> String {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(env!("CARGO_BIN_EXE_geo-loc-qc"))
        .arg(input)
        .args(options)
        .output()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(code),
        "stdout={}; stderr={}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    if code == 2 {
        assert!(stdout.is_empty(), "partial stdout on invalid data");
        assert!(!stderr.is_empty());
        String::from_utf8(stderr).unwrap()
    } else {
        assert!(stderr.is_empty());
        String::from_utf8(stdout).unwrap()
    }
}
fn custom(label: &str, csv: &str, opts: &[&str], code: i32) -> String {
    fs::create_dir_all("target").unwrap();
    let path = Path::new("target").join(format!("case-{label}-{}.csv", std::process::id()));
    fs::write(&path, csv).unwrap();
    let result = run(&path, opts, code);
    fs::remove_file(path).unwrap();
    result
}

#[test]
fn inclusive_thresholds_and_excluded_control() {
    let text = run(Path::new("examples/survey.csv"), &BASE, 0);
    assert!(text.contains(r#""counts":{"total":4,"control":1,"check":3},"denominator":3"#));
    assert!(text.contains(r#""p95":5.0,"max":5.0"#));
    assert!(text.contains(r#""p95":3.0,"max":3.0"#));
    assert!(text.contains(r#""passed":true,"exit_code":0,"reasons":[]"#));
    assert!(text.contains(r#""role":"control","included":false"#));
}
#[test]
fn simultaneous_gate_failures() {
    let mut opts = BASE;
    opts[5] = "4.999";
    opts[7] = "2.999";
    opts[9] = "4";
    let text = run(Path::new("examples/survey.csv"), &opts, 1);
    assert!(text.contains(r#""passed":false,"exit_code":1"#));
    for reason in [
        "INSUFFICIENT_CHECKS",
        "HORIZONTAL_P95_EXCEEDED",
        "VERTICAL_P95_EXCEEDED",
    ] {
        assert!(text.contains(reason));
    }
}
#[test]
fn only_controls_have_null_metrics() {
    let text = custom(
        "controls",
        &format!("{HEADER}\nA,control,1,2,3,1,2,3\n"),
        &BASE,
        1,
    );
    assert!(text.contains(r#""denominator":0"#));
    assert!(text.contains(r#""metrics":null"#));
    assert!(text.contains(r#""reasons":["INSUFFICIENT_CHECKS"]"#));
}
#[test]
fn nearest_rank_at_boundary_and_no_refit() {
    let mut data = format!("{HEADER}\n");
    let mut opts = BASE;
    opts[5] = "19";
    opts[7] = "19";
    for i in 1..=21 {
        let twice = 2 * i;
        data.push_str(&format!("p{i},check,{i},0,0,{twice},0,-{i}\n"));
        if i == 20 {
            let t = custom("n20", &data, &opts, 0);
            assert!(t.contains(r#""p95_rank":19"#));
            assert_eq!(t.matches(r#""p95":19.0,"max":20.0"#).count(), 2);
        }
    }
    let t = custom("n21", &data, &opts, 1);
    assert!(t.contains(r#""p95_rank":20"#));
    assert_eq!(t.matches(r#""p95":20.0,"max":21.0"#).count(), 2);
    let mut opts = BASE;
    opts[9] = "1";
    let t = custom(
        "bias",
        &format!("{HEADER}\np,check,1,2,3,1,2,-1\n"),
        &opts,
        1,
    );
    assert!(t.contains(r#""vertical_bias_m":-4.0"#));
}
#[test]
fn reject_duplicate_ids_and_relabelled_controls() {
    for row in [
        "rep,check,2,2,3,0,0,0",
        "other,check,-0,2,3,0,0,0",
        "other,control,0,2,3,0,0,0",
    ] {
        let t = custom(
            "dupe",
            &format!("{HEADER}\nrep,control,0,2,3,1,2,3\n{row}\n"),
            &BASE,
            2,
        );
        assert!(t.contains("line 3"));
    }
}
#[test]
fn reject_partial_bad_and_nonfinite_inputs() {
    for row in [
        "",
        "\n",
        "a,check,0,1,2,0,1",
        "a,check,0,1,2,0,1,2,3",
        ",check,0,1,2,0,1,2",
        " b,check,0,1,2,0,1,2",
        "a,other,0,1,2,0,1,2",
        "a,check,0,1,2,NaN,1,2",
        "a,control,0,1,2,inf,1,2",
        "a,check,0,1,2,1e-1000,1,2",
        "a,check,1e308,1,2,-1e308,1,2",
        "\"a,check,0,1,2,0,1,2",
    ] {
        custom("bad", &format!("{HEADER}\n{row}"), &BASE, 2);
    }
    custom(
        "bad-header",
        &format!("{HEADER},extra\na,check,0,1,2,0,1,2"),
        &BASE,
        2,
    );
}
#[test]
fn reject_bad_gate_options() {
    let p = Path::new("examples/survey.csv");
    for (i, val) in [
        (1, "EPSG:4326"),
        (1, "LOCAL_"),
        (3, "ft"),
        (5, "-1"),
        (5, "NaN"),
        (7, "inf"),
        (9, "0"),
        (9, "2.5"),
        (8, "--units"),
    ] {
        let mut opts = BASE;
        opts[i] = val;
        run(p, &opts, 2);
    }
    run(p, &BASE[..8], 2);
    run(Path::new("examples/missing.csv"), &BASE, 2);
}
#[test]
fn quoted_identifiers_and_stable_results() {
    let a = "\"北,\"\"A\"\"\",check,0,0,0,1,1,1";
    let b = "b,check,1,2,3,4,5,6";
    let t = custom(
        "utf8",
        &format!("\u{feff}{HEADER}\r\n{a}\r\n{b}\r\n"),
        &BASE,
        1,
    );
    let u = custom("utf8", &format!("{HEADER}\n{b}\n{a}\n"), &BASE, 1);
    assert_eq!(t, u);
    assert!(t.contains(r#""id":"北,\"A\"""#));
}
#[test]
fn stable_rmse_does_not_square_large_values_directly() {
    let text = custom(
        "scale",
        &format!("{HEADER}\nl,check,0,0,0,1e200,0,-1e200\n"),
        &BASE,
        1,
    );
    assert!(text.contains(r#""rmse":1e200"#));
    assert!(!text.contains("inf"));
}
