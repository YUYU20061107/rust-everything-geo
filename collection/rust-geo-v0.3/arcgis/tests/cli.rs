use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(plan: &Path, mode: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_geo-flow"))
        .arg(plan)
        .arg(mode)
        .output()
        .unwrap()
}
fn example(mode: &str) -> String {
    let out = cli(Path::new("examples/survey.flow"), mode);
    assert!(out.status.success(), "{:?}", out.stderr);
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn aggregates_and_empty_center() {
    assert_eq!(
        example("stats"),
        include_str!("../examples/expected.csv").replace("\r\n", "\n")
    );
}
#[test]
fn boundary_included_in_both_circles() {
    assert_eq!(example("join"),"center_id,observation_id,distance_m,value\nA,p1,0,2\nA,\"p,2\",5,6\nB,\"p,2\",5,6\nB,p3,2,10\n");
}
#[test]
fn intermediate_outputs() {
    assert_eq!(
        example("check"),
        "OK centers=3 observations=4 radius_m=5 crs=EPSG:32649 distance=planar\n"
    );
    assert_eq!(
        example("buffers"),
        "center_id,x,y,radius_m\nA,500000,2500000,5\nB,500008,2500000,5\nC,500100,2500000,5\n"
    );
}

#[test]
fn rejected_inputs_and_stats_overflow() {
    let dir = Path::new("target").join(format!("cli-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let plan = dir.join("test.flow");
    let survey = include_str!("../examples/survey.flow");
    let fail = |needle: &str| {
        let out = cli(&plan, "stats");
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty(), "partial output on failure");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains(needle), "{err}");
    };
    for (key, new) in [
        ("units=m", "units=deg"),
        ("radius=5", "radius=0"),
        ("radius=5", "radius=NaN"),
        ("units=m", "units=m\nunits=m"),
    ] {
        fs::write(&plan, survey.replace(key, new)).unwrap();
        fail("[plan]");
    }
    fs::write(&plan, survey.replace("32649", "3857")).unwrap();
    let stations = dir.join("stations.csv");
    let obs = dir.join("observations.csv");
    fs::write(&stations, "id,x,y\nA,0,0\nA,1,1\n").unwrap();
    fail("[buffer]");
    fs::write(&stations, "id,x,y\nA,0,0\n").unwrap();
    for row in [
        "o,0,0,inf",
        "o,0,0",
        "\"bad,0,0,1",
        "o,0,0,1\no,0,0,2",
        "o,NaN,0,2",
    ] {
        fs::write(&obs, format!("id,x,y,reading\n{row}\n")).unwrap();
        fail("[join]");
    }
    fs::write(&obs, "id,x,y,reading\n1,0,0,1e308\n2,0,0,1e308\n").unwrap();
    fail("[stats]");
    fs::write(&obs, "id,x,y,reading\nc,0,0,-1e16\nb,0,0,1\na,0,0,1e16\n").unwrap();
    let first = cli(&plan, "stats");
    assert!(first.status.success());
    assert!(String::from_utf8_lossy(&first.stdout).contains("A,3,1,"));
    fs::write(&obs, "id,x,y,reading\na,0,0,1e16\nc,0,0,-1e16\nb,0,0,1\n").unwrap();
    assert_eq!(first.stdout, cli(&plan, "stats").stdout);
    for file in [plan, stations, obs] {
        fs::remove_file(file).unwrap()
    }
    fs::remove_dir(dir).unwrap();
}

// Isolate tests from one another, survive a previous interrupted run, and use
// removable empty directories for all per-test input files.
fn with_plan(name: &str, run: impl FnOnce(&Path, &Path)) {
    let dir = Path::new("target").join(format!("case-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let plan = dir.join("test.flow");
    fs::write(&plan, include_str!("../examples/survey.flow")).unwrap();
    fs::write(
        dir.join("stations.csv"),
        include_str!("../examples/stations.csv"),
    )
    .unwrap();
    fs::write(
        dir.join("observations.csv"),
        include_str!("../examples/observations.csv"),
    )
    .unwrap();
    run(&dir, &plan);
    for file in [plan, dir.join("stations.csv"), dir.join("observations.csv")] {
        fs::remove_file(file).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}
fn rejects(plan: &Path, mode: &str, needle: &str) {
    let out = cli(plan, mode);
    assert_eq!(
        out.status.code(),
        Some(2),
        "unexpected exit {mode}: {out:?}"
    );
    assert!(out.stdout.is_empty(), "partial CSV: {out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(needle),
        "unexpected error in {mode}: {out:?}"
    );
}

#[test]
fn reject_legacy_and_geographic_in_every_mode() {
    with_plan("degrees", |dir, plan| {
        fs::write(dir.join("stations.csv"), "id,x,y\nA,113,23\n").unwrap();
        fs::write(
            dir.join("observations.csv"),
            "id,x,y,reading\nfar,113.01,23,7\n",
        )
        .unwrap();
        let modern = include_str!("../examples/survey.flow");
        for (content, reason) in [
            (
                modern
                    .lines()
                    .filter(|s| !s.contains(".crs="))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .replace("version=2", "version=1"),
                "require version=2",
            ),
            (modern.replace("32649", "4326"), "projected metre"),
            (modern.to_string(), "area of use"),
        ] {
            fs::write(plan, content).unwrap();
            for mode in ["check", "join", "stats", "buffers"] {
                rejects(plan, mode, reason);
            }
        }
    });
}
#[test]
fn reject_missing_mismatched_nonmetric_or_invalid_crs() {
    with_plan("crs", |_, plan| {
        let modern = include_str!("../examples/survey.flow");
        for (content, reason) in [
            (
                modern.replace("buffer.crs=EPSG:32649", ""),
                "missing buffer.crs",
            ),
            (
                modern.replace("join.crs=EPSG:32649", ""),
                "missing join.crs",
            ),
            (
                modern.replace("join.crs=EPSG:32649", "join.crs=EPSG:32650"),
                "CRS mismatch",
            ),
            (modern.replace("32649", "2263"), "projected metre"), // US survey foot
            (modern.replace("32649", "4978"), "projected metre"), // geocentric in metres
            (modern.replace("32649", "999999"), "cannot resolve"),
            (
                modern.replace("32649", "4326+5773"),
                "expected explicit CRS",
            ),
            (modern.replace("32649", "32649;"), "expected explicit CRS"),
        ] {
            fs::write(plan, content).unwrap();
            rejects(plan, "check", reason);
        }
    });
}
#[test]
fn mislabelled_samples_also_rejected_before_buffer_output() {
    with_plan("samples", |dir, plan| {
        fs::write(
            dir.join("observations.csv"),
            "id,x,y,reading\nfar,113.01,23,7\n",
        )
        .unwrap();
        for mode in ["check", "buffers", "join", "stats"] {
            rejects(plan, mode, "[join]");
        }
    });
}
#[test]
fn known_distances_and_late_overflow_never_publish_partial_stats() {
    with_plan("oracle", |dir, plan| {
        fs::write(
            dir.join("stations.csv"),
            "id,x,y\nA,500000,2500000\nZ,500100,2500000\n",
        )
        .unwrap();
        fs::write(dir.join("observations.csv"),"id,x,y,reading\nE,500005,2500000,1\nW,499995,2500000,2\nN,500000,2500005,3\nS,500000,2499995,4\nD,499997,2499996,5\nO,500005.001,2500000,100\n").unwrap();
        assert_eq!(
            String::from_utf8(cli(plan, "stats").stdout).unwrap(),
            "center_id,count,sum,mean,min,max\nA,5,15,3,1,5\nZ,0,0,,,\n"
        );
        fs::write(
            dir.join("observations.csv"),
            "id,x,y,reading\na,500000,2500000,1\nb,500100,2500000,1e308\nc,500101,2500000,1e308\n",
        )
        .unwrap();
        rejects(plan, "stats", "center Z: sum overflow");
    });
}

#[test]
fn indexed_join_matches_integer_oracle_across_validation_blocks() {
    use std::collections::BTreeSet;
    use std::fmt::Write;
    with_plan("integer-oracle", |dir, plan| {
        let mut stations = String::from("id,x,y\n");
        let mut samples = String::from("id,x,y,reading\n");
        let mut expected = BTreeSet::new();
        let centers: [(i32, i32); 5] = [(-16, -12), (0, 0), (8, 0), (21, 5), (45, 45)];
        for (c, (x, y)) in centers.iter().enumerate() {
            writeln!(stations, "C{c},{},{}", 500000 + x, 2500000 + y).unwrap();
        }
        // 65 * 65 > 4096 forces a second coordinate-validation batch.
        for x in -32i32..=32 {
            for y in -32i32..=32 {
                let id = format!("p{x}_{y}");
                writeln!(samples, "{id},{},{},1", 500000 + x, 2500000 + y).unwrap();
                for (c, (cx, cy)) in centers.iter().enumerate() {
                    if (x - cx).pow(2) + (y - cy).pow(2) <= 25 {
                        expected.insert(format!("C{c},{id}"));
                    }
                }
            }
        }
        fs::write(dir.join("stations.csv"), stations).unwrap();
        fs::write(dir.join("observations.csv"), &samples).unwrap();
        let out = cli(plan, "join");
        assert!(out.status.success(), "{out:?}");
        let csv = String::from_utf8(out.stdout).unwrap();
        let mut actual = BTreeSet::new();
        for line in csv.lines().skip(1) {
            let key = line.split(',').take(2).collect::<Vec<_>>().join(",");
            assert!(actual.insert(key), "duplicate pair");
        }
        assert_eq!(actual, expected);
        samples.push_str("bad,113,23,1\n");
        fs::write(dir.join("observations.csv"), samples).unwrap();
        rejects(plan, "join", "line 4227");
    });
}
