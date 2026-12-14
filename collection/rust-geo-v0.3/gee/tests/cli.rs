use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
fn work(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!("test-{}-{tag}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}
fn run(input: &Path, out: &Path, band: &str, start: &str, bbox: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_geo-composite"))
        .arg(input)
        .arg(out)
        .args([
            "--start",
            start,
            "--end",
            "2025-02-01",
            "--bbox",
            bbox,
            "--band",
            band,
        ])
        .output()
        .unwrap()
}
fn ok(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}
const BBOX: &str = "113,22,114,23";
const START: &str = "2025-01-01";
#[test]
fn median_validity_filters_and_georeferencing() {
    let d = work("good");
    for (k, expected) in [
        ("B04", [-9999., 111., 402., 408., 814., 815.]),
        ("B08", [-9999., 911., 602., 608., 214., 215.]),
    ] {
        let out = d.join(format!("{k}.tif"));
        let input = Path::new("fixtures/items.json");
        ok(run(input, &out, k, START, BBOX));
        let xyz = ok(Command::new("gdal_translate")
            .args(["-q", "-of", "XYZ"])
            .arg(&out)
            .arg("/vsistdout/")
            .output()
            .unwrap());
        let values: Vec<f64> = xyz
            .lines()
            .map(|s| s.split_whitespace().last().unwrap().parse().unwrap())
            .collect();
        assert_eq!(values.len(), 24);
        assert_eq!(values[..6], expected);
        let meta = out.with_extension("tif.json");
        ok(Command::new("jq").args(["-e","([.items[].id]==[\"s0\",\"s1\",\"s2\"]) and .valid_pixels==23 and .valid_samples==65 and .grid.shape==[4,6]"]).arg(meta).output().unwrap());
        let info = ok(Command::new("gdalinfo")
            .arg("-json")
            .arg(&out)
            .output()
            .unwrap());
        let info_path = d.join("info.json");
        fs::write(&info_path, info).unwrap();
        ok(Command::new("jq").args(["-e",r#".size==[6,4] and .geoTransform==[113.1,0.01,0,22.9,0,-0.01] and (.coordinateSystem.wkt|contains("4326")) and .bands[0].noDataValue == -9999 and .bands[0].type=="Float32""#]).arg(info_path).output().unwrap());
        assert!(!run(input, &out, k, START, BBOX).status.success());
    }
    fs::remove_dir_all(d).unwrap();
}
#[test]
fn reject_shifted_qa() {
    let d = work("mismatch");
    let input = d.join("items.json");
    let out = d.join("out.tif");
    let json = fs::read_to_string("fixtures/items.json")
        .unwrap()
        .replace("s0_SCL.tif", "shifted.tif")
        .replace("\"./", "\"../../fixtures/");
    fs::write(&input, json).unwrap();
    let result = run(&input, &out, "B04", START, BBOX);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Grid mismatch"));
    assert!(!out.exists());
    fs::remove_dir_all(d).unwrap();
}
#[test]
fn reject_bad_query_empty_result_and_missing_band() {
    let d = work("errors");
    let out = d.join("out.tif");
    for (k, start, bbox) in [
        ("B04", "2025-01-32", BBOX),
        ("B04", START, "0,0,1,1"),
        ("B04", START, "114,22,113,23"),
        ("absent", START, BBOX),
    ] {
        let result = run(Path::new("fixtures/items.json"), &out, k, start, bbox);
        assert!(!result.status.success());
        assert!(!out.exists())
    }
    fs::remove_dir_all(d).unwrap();
}
#[test]
fn preserve_existing_manifest_and_remove_reservation() {
    let d = work("reservation");
    let out = d.join("out.tif");
    let meta = d.join("out.tif.json");
    fs::write(&meta, b"existing").unwrap();
    let result = run(Path::new("fixtures/items.json"), &out, "B04", START, BBOX);
    assert!(!result.status.success());
    assert_eq!(fs::read(meta).unwrap(), b"existing");
    assert!(!out.exists());
    fs::remove_dir_all(d).unwrap();
}

fn pair(input: &Path, out: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_geo-composite"))
        .arg(input)
        .arg(out)
        .args([
            "--start",
            START,
            "--end",
            "2025-02-01",
            "--bbox",
            BBOX,
            "--band",
            "B04",
            "--paired-band",
            "B08",
        ])
        .output()
        .unwrap()
}
fn values(path: &Path, band: &str) -> Vec<i32> {
    let xyz = ok(Command::new("gdal_translate")
        .args(["-q", "-b", band, "-of", "XYZ"])
        .arg(path)
        .arg("/vsistdout/")
        .output()
        .unwrap());
    xyz.lines()
        .map(|line| line.split_whitespace().last().unwrap().parse().unwrap())
        .collect()
}
#[test]
fn observed_pair_is_from_one_source_with_lineage() {
    let d = work("paired");
    let items = Path::new("fixtures/items.json");
    let out = d.join("pair.tif");
    ok(pair(items, &out));
    let prov = d.join("pair.tif.provenance.tif");
    let a = values(&out, "1");
    let b = values(&out, "2");
    let indices = values(&prov, "1");
    let counts = values(&prov, "2");
    assert_eq!(indices[..6], [0, 1, 1, 1, 2, 2]);
    assert_eq!(counts[..6], [0, 2, 1, 2, 3, 3]);
    assert_eq!(counts.iter().sum::<i32>(), 65);
    let src: Vec<_> = (0..3)
        .map(|i| {
            let read = |k: &str| values(&PathBuf::from(format!("fixtures/s{i}_{k}.tif")), "1");
            (read("B04"), read("B08"), read("SCL"))
        })
        .collect();
    assert_eq!(a.len(), 24);
    for x in 0..24 {
        let mut n = 0;
        for (red, nir, qa) in &src {
            if red[x] != -9999 && nir[x] != -9999 && matches!(qa[x], 4..=6) {
                n += 1;
            }
        }
        assert_eq!(counts[x], n);
        if n == 0 {
            assert_eq!((a[x], b[x], indices[x]), (-9999, -9999, 0));
            continue;
        }
        let (red, nir, qa) = &src[indices[x] as usize - 1];
        assert!(matches!(qa[x], 4..=6));
        assert_eq!((a[x], b[x]), (red[x], nir[x]));
    }
    // Two valid observations at the fourth pixel; their midpoint was never measured.
    let independent = |k: &str| {
        let path = d.join(format!("{k}.tif"));
        ok(run(items, &path, k, START, BBOX));
        values(&path, "1")[3]
    };
    let synthetic = (independent("B04"), independent("B08"));
    assert_eq!(synthetic, (408, 608));
    assert!(!src.iter().any(|(r, n, _)| (r[3], n[3]) == synthetic));
    assert_eq!((a[3], b[3], indices[3]), (403, 603, 1));
    ok(Command::new("jq").args(["-e",r#".items[0].scene_index==1 and .items[0].id=="s0" and .provenance.href=="pair.tif.provenance.tif" and .bands==["B04","B08"] and .valid_samples==65"#]).arg(d.join("pair.tif.json")).output().unwrap());
    fs::remove_dir_all(d).unwrap();
}
#[test]
fn paired_band_nodata_excludes_the_entire_scene_and_existing_sidecars_are_safe() {
    let d = work("shared");
    let out = d.join("pair.tif");
    let input = d.join("items.json");
    let prov = d.join("pair.tif.provenance.tif");
    // Only the NIR sample in s1 is NoData at x=0,y=1. Its red is still valid.
    ok(Command::new("gdal_translate")
        .args(["-q", "-a_nodata", "916", "fixtures/s1_B08.tif"])
        .arg(d.join("masked.tif"))
        .output()
        .unwrap());
    let json = fs::read_to_string("fixtures/items.json")
        .unwrap()
        .replace("\"./", "\"../../fixtures/")
        .replace("../../fixtures/s1_B08.tif", "masked.tif");
    fs::write(&input, json).unwrap();
    fs::write(&prov, b"do not overwrite").unwrap();
    assert!(!pair(&input, &out).status.success());
    assert_eq!(fs::read(&prov).unwrap(), b"do not overwrite");
    assert!(!out.exists() && !d.join("pair.tif.json").exists());
    fs::remove_file(&prov).unwrap();
    ok(pair(&input, &out));
    assert_eq!((values(&prov, "1")[6], values(&prov, "2")[6]), (1, 2));
    assert_eq!((values(&out, "1")[6], values(&out, "2")[6]), (106, 906));
    fs::remove_dir_all(d).unwrap();
}
#[test]
fn reject_paired_scale_or_offset_instead_of_silently_changing_distances() {
    let d = work("metadata");
    let input = d.join("items.json");
    let out = d.join("pair.tif");
    let json = fs::read_to_string("fixtures/items.json")
        .unwrap()
        .replace("\"./", "\"../../fixtures/")
        .replace("../../fixtures/s1_B08.tif", "scaled.tif");
    fs::write(&input, json).unwrap();
    for (flag, value) in [("-a_scale", "0.001"), ("-a_offset", "-5")] {
        ok(Command::new("gdal_translate")
            .args(["-q", flag, value, "fixtures/s1_B08.tif"])
            .arg(d.join("scaled.tif"))
            .output()
            .unwrap());
        let result = pair(&input, &out);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("Pre-scale spectra"));
        assert!(
            !out.exists()
                && !d.join("pair.tif.provenance.tif").exists()
                && !d.join("pair.tif.json").exists()
        );
    }
    fs::remove_dir_all(d).unwrap();
}

fn edited_fixture(dir: &Path, query: &str) -> PathBuf {
    let path = dir.join("items.json");
    let json = ok(Command::new("jq")
        .arg(query)
        .arg("fixtures/items.json")
        .output()
        .unwrap());
    fs::write(&path, json.replace("\"./", "\"../../fixtures/")).unwrap();
    path
}
fn verify(path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_geo-composite"))
        .arg("--verify")
        .arg(path)
        .output()
        .unwrap()
}
#[test]
fn stac_scale_units_and_catalog_shape_are_checked() {
    let d = work("stac");
    let out = d.join("pair.tif");
    for query in [
        r#".features[0].assets.B04."raster:bands"=[{"scale":0.0001}]"#,
        r#".features[0].assets.B08.bands=[{"raster:offset":-10}]"#,
        r#".features[0].assets.SCL.offset=10"#,
        r#".features[0].assets.B08.bands=[{"raster:nodata":0}]"#,
        r#".features[0].assets.B04."raster:bands"=[{"nodata":999}]"#,
        r#".features[0].assets.B04."raster:scale"="1""#,
        r#".features[0].assets.SCL.unit="kelvin""#,
        r#".features[0].assets.B04.unit="m""#,
        r#".features[].assets.B04.unit="reflectance"|.features[].assets.B08.bands=[{"unit":"K"}]"#,
        r#".features[0].assets.B04.unit="foo"|.features[0].assets.B04.bands=[{"unit":"bar"}]"#,
        r#".,."#,
    ] {
        let p = edited_fixture(&d, query);
        let result = pair(&p, &out);
        assert!(!result.status.success(), "unexpected success: {query}");
        assert!(!out.exists() && !d.join("pair.tif.json").exists());
    }
    let input = edited_fixture(
        &d,
        r#".features[].assets.B04."raster:bands"=[{"scale":1,"offset":0,"unit":"reflectance","nodata":-9999}] | .features[].assets.B08.bands=[{"raster:unit":"reflectance"}]"#,
    );
    ok(pair(&input, &out));
    ok(Command::new("jq")
        .args(["-e", r#".spectral_unit=="reflectance""#])
        .arg(d.join("pair.tif.json"))
        .output()
        .unwrap());
    fs::remove_dir_all(d).unwrap();
}
#[test]
fn tie_by_item_id_is_stable_across_catalog_reordering() {
    let d = work("ties");
    let input = edited_fixture(&d, ".features |= reverse");
    let legacy = d.join("default.tif");
    ok(pair(&input, &legacy));
    assert_eq!(values(&legacy, "1")[3], 413);
    for (name, file) in [
        ("normal", Path::new("fixtures/items.json")),
        ("reversed", input.as_path()),
    ] {
        let out = d.join(format!("{name}.tif"));
        ok(Command::new(env!("CARGO_BIN_EXE_geo-composite"))
            .arg(file)
            .arg(&out)
            .args([
                "--start",
                START,
                "--end",
                "2025-02-01",
                "--bbox",
                BBOX,
                "--paired-band",
                "B08",
                "--tie-break",
                "id",
            ])
            .output()
            .unwrap());
        assert_eq!(values(&out, "1")[3], 403);
        let index = values(&out.with_extension("tif.provenance.tif"), "1")[3];
        let check = format!(".items[{}].id==\"s0\"", index - 1);
        ok(Command::new("jq")
            .args(["-e", &check])
            .arg(out.with_extension("tif.json"))
            .output()
            .unwrap());
    }
    fs::remove_dir_all(d).unwrap();
}
#[test]
fn sha_receipt_detects_mutations_and_orphans() {
    let d = work("sha");
    let input = edited_fixture(&d, r#".features[0].assets.B04.href="local.tif""#);
    let asset = d.join("local.tif");
    fs::copy("fixtures/s0_B04.tif", &asset).unwrap();
    let out = d.join("pair.tif");
    let meta = d.join("pair.tif.json");
    let orphan = d.join("pair.tif.msk");
    fs::write(&orphan, b"mask").unwrap();
    assert!(!pair(&input, &out).status.success());
    assert!(!out.exists());
    fs::remove_file(&orphan).unwrap();
    ok(pair(&input, &out));
    assert!(ok(verify(&meta)).contains("12 file"));
    for file in [&asset, &input, &out, &d.join("pair.tif.provenance.tif")] {
        let original = fs::read(file).unwrap();
        fs::write(file, b"mutated").unwrap();
        let res = verify(&meta);
        assert!(!res.status.success());
        assert!(String::from_utf8_lossy(&res.stderr).contains("SHA-256 mismatch"));
        fs::write(file, original).unwrap();
    }
    fs::write(&orphan, b"new mask").unwrap();
    assert!(!verify(&meta).status.success());
    fs::remove_file(&orphan).unwrap();
    ok(verify(&meta));
    fs::remove_dir_all(d).unwrap();
}
#[test]
fn external_masks_are_receipted() {
    let d = work("external");
    let input = edited_fixture(&d, r#".features[0].assets.B04.href="external.tif""#);
    ok(Command::new("gdal_translate")
        .args([
            "--config",
            "GDAL_TIFF_INTERNAL_MASK",
            "NO",
            "-q",
            "-mask",
            "1",
            "fixtures/s0_B04.tif",
        ])
        .arg(d.join("external.tif"))
        .output()
        .unwrap());
    let msk = d.join("external.tif.msk");
    assert!(msk.is_file());
    ok(pair(&input, &d.join("pair.tif")));
    let receipt = d.join("pair.tif.json");
    ok(verify(&receipt));
    assert!(fs::read_to_string(&receipt)
        .unwrap()
        .contains("external.tif.msk"));
    fs::write(&msk, b"mutated").unwrap();
    assert!(!verify(&receipt).status.success());
    fs::remove_dir_all(d).unwrap();
}
