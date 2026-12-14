use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, path::PathBuf};

const OBS: &str = include_str!("../fixtures/views.csv");
const PAIRS: &str = include_str!("../fixtures/pairs.csv");
const HEADER: &str="id_a,id_b,year_a,year_b,distance_m,heading_delta_deg,radius_m,max_heading_deg,missing_heading\n";

fn invoke(obs: &str, pairs: &str) -> Output {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!(
            "test-evidence-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("obs.csv"), obs).unwrap();
    fs::write(path.join("pairs.csv"), pairs).unwrap();
    let ret = Command::new(env!("CARGO_BIN_EXE_geo-evidence"))
        .current_dir(&path)
        .args(["obs.csv", "pairs.csv"])
        .output()
        .unwrap();
    fs::remove_dir_all(path).unwrap();
    ret
}
fn valid(obs: &str, pairs: &str) -> String {
    let out = invoke(obs, pairs);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn reject(obs: &str, pairs: &str) {
    let out = invoke(obs, pairs);
    assert_eq!(out.status.code(), Some(2), "{obs} {pairs}");
    assert!(out.stdout.is_empty() && !out.stderr.is_empty());
}
#[test]
fn matcher_fixture() {
    let doc = valid(OBS, PAIRS);
    for (pattern, n) in [
        (r#""type":"Point""#, 7),
        (r#""type":"LineString""#, 1),
        (r#""type":"MultiPoint""#, 2),
        (r#""kind":"pair""#, 3),
        (r#""display":"longitude_wrap""#, 1),
        (r#""display":"coincident""#, 1),
        (r#""id_a":"岛,\"A\"""#, 2),
        (r#""coordinates":[113.3,23.1]"#, 2),
        (r#""heading_delta_deg":null"#, 1),
    ] {
        assert_eq!(doc.matches(pattern).count(), n, "{pattern}");
    }
}
#[test]
fn independent_of_rows_and_line_endings() {
    let reverse = |s: &str| {
        let mut lines = s.lines();
        format!(
            "\u{feff}{}\r\n{}",
            lines.next().unwrap(),
            lines.rev().collect::<Vec<_>>().join("\r\n")
        )
    };
    assert_eq!(valid(OBS, PAIRS), valid(&reverse(OBS), &reverse(PAIRS)));
}
#[test]
fn no_heading_and_polar_equivalence() {
    let doc = valid(
        "year,lon,lat,id\n2019,150,90,a\n2020,100,90,b",
        &format!("{HEADER}a,b,2019,2020,0,,0,,allow"),
    );
    assert!(doc.contains(r#""display":"coincident""#));
    assert!(doc.contains(r#""max_heading_deg":null"#));
}
#[test]
fn empty_year_only_and_escaped_id() {
    assert_eq!(
        valid("id,lat,lon,year", HEADER),
        "{\"type\":\"FeatureCollection\",\"features\":[\n]}\n"
    );
    assert!(valid("id,lat,lon,year\nabc\\xyz,45,-122,2001", HEADER).contains(r#""id":"abc\\xyz""#));
}
#[test]
fn bad_observation() {
    for row in [
        "a,NaN,1,2024-01-02,30",
        "a,1,inf,2024-01-02,",
        "a,91,1,2024-01-02,",
        "a,1,-181,2024-01-02,",
        "a,1,1,2024-01-02,360",
        "a,1,1,1900-02-29,",
        "a,1,1,2024-13-02,",
        "a,1,1,2024-01-00,",
        "a,1,1,0000-01-02,",
        "a,1,1,2013,",
        "far,1,1,2023-01-01,",
        ",1,1,2021-10-10,",
        "\"a\"yy,1,2,2019-12-01,",
        "a,1,1,2024-01-02",
    ] {
        reject(&format!("{OBS}{row}"), HEADER);
    }
    reject("id,lat,lon,year,date", HEADER);
    reject("id,lat,lat,year", HEADER);
    reject(OBS, &HEADER.replace("year_a", "year_b"));
}
#[test]
fn invalid_pair_rejects_entire_file() {
    for row in [
        "x,west-2024,2022,2024,11.119508,2,20,10,allow",
        "east-2022,west-2024,2021,2024,11.119508,2,20,10,allow",
        "west-2024,east-2022,2024,2022,11.119508,2,20,10,allow",
        "city-b,city-c,2021,2021,0,175,20,,allow",
    ] {
        reject(OBS, &format!("{PAIRS}{row}"));
    }
    reject(OBS, &format!("{PAIRS}{}", PAIRS.lines().last().unwrap()));
}
#[test]
fn tampered_pair_metadata() {
    for fields in [
        "0,2,20,10,allow",
        "11.119508,2,1,10,allow",
        "11.119508,2,20,1,allow",
        "11.119508,3,20,10,allow",
        "11.119508,,20,10,allow",
        "11.119508,2,20,10,ok",
        "11.119508,2,20,,reject",
        "11.119508,2,NaN,10,allow",
        "11.119508,2,20,181,allow",
    ] {
        reject(
            OBS,
            &format!("{HEADER}east-2022,west-2024,2022,2024,{fields}"),
        );
    }
    reject(OBS, &PAIRS.replace("allow", "reject"));
}

#[test]
fn heading_wrap_exact_limit_and_real_excess() {
    let views = "id,lat,lon,year,heading\na,0,0,2020,359.9\nb,0,0,2021,0.1\n";
    let pairs = format!("{HEADER}a,b,2020,2021,0,0.2,1,0.2,reject\n");
    assert!(valid(views, &pairs).contains(r#""heading_delta_deg":0.2"#));
    // Even an understated CSV delta within the comparison tolerance must not
    // bypass an actual above-limit difference.
    let above = views.replace("2021,0.1", "2021,0.10000000001");
    reject(&above, &pairs);
    reject(&above, &pairs.replace("0.2,1,", "0.20000000001,1,"));
}
